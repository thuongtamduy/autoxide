//! Kiểm chuỗi băm của một khách thành job `audit.verify_chain`: kiểm cả chuỗi đọc mọi dòng của khách — quá lâu cho một
//! request trên khách lớn. `POST /audit/verification` xếp một lần kiểm, `GET` trả kết quả lần gần nhất (lưu ở
//! `audit_verification`, ký HMAC bằng khoá chuỗi của khách) và có lần nào đang chờ không.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{TimeUnit, Timestamp};
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::unstable::security::DataKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::Verification;
use crate::events::ChainBroken;
use crate::http::VerificationResponse;
use crate::service::AuditService;

/// Loại job kiểm chuỗi của một khách.
pub(crate) const VERIFY_JOB: &str = "audit.verify_chain";

/// Job [`VERIFY_JOB`]: không mang gì, khách là khách của job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct VerifyChain {}

impl Job for VerifyChain {
    const KIND: &'static str = VERIFY_JOB;
}

/// Bên chạy job [`VERIFY_JOB`].
pub(crate) struct VerifyJob(pub Arc<AuditService>);

#[autoxide_kernel::async_trait]
impl JobHandler for VerifyJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("audit.verify_chain needs a tenant"))?;
        self.0.record_check(tenant).await
    }

    /// Job hỏng hẳn (vào dead-letter): bỏ cờ "đang chờ" để `GET` không báo `pending` mãi và `POST` sau xếp được lần mới.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Some(tenant) = &job.tenant else { return };
        tracing::warn!(tenant = %tenant.id(), error, "audit chain check gave up");
        let cleared = clear_pending(tenant);
        if let Err(error) = cleared.await {
            tracing::warn!(error = %error, "cannot clear the pending audit chain check");
        }
    }
}

/// Bỏ cờ "đang chờ" của khách `tenant`.
pub(crate) async fn clear_pending(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Verification>()
        .set(Verification::REQUESTED_AT, None)
        .set(Verification::REQUESTED_BY, None)
        .exec()
        .await?;
    transaction.commit().await
}

/// Hai khoá chống xếp trùng: nhiều nhất hai job kiểm chờ / chạy mỗi khách. Job đang chạy giữ một khoá tới khi hàng đợi
/// đánh dấu nó xong (cả sau khi nó đã ghi kết quả), nên yêu cầu tới trong lúc đó vẫn xếp được ở khoá kia.
const UNIQUE: [&str; 2] = ["audit.verify_chain", "audit.verify_chain.again"];

/// Xếp một job kiểm ở khoá đang rảnh; `false`: cả hai khoá đều có job chờ hay chạy (không xếp gì).
async fn enqueue_check(
    jobs: &autoxide_kernel::job::JobQueue,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
) -> Result<bool, Error> {
    for key in UNIQUE {
        let options = EnqueueOptions::default().unique_while_pending(key);
        if jobs.enqueue(transaction, tenant, &VerifyChain {}, options).await?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Kết quả một lần kiểm (chưa ký).
struct Outcome {
    status: &'static str,
    entries: i64,
    removed_before: Option<i64>,
    broken_sequence: Option<i64>,
    broken_entry_id: Option<Uuid>,
    reason: Option<String>,
    checkpoint_sequence: Option<i64>,
}

/// Chuỗi được ký của kết quả `row` (mọi cột kết quả, khách, khoá).
fn signed_text(tenant: TenantKey, row: &Verification) -> String {
    let opt = |value: Option<String>| value.unwrap_or_default();
    format!(
        "audit-verification-v1|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        tenant.as_uuid(),
        opt(row.key_id.map(|id| id.to_string())),
        opt(row.checked_at.map(|at| at.to_rfc3339())),
        opt(row.status.clone()),
        row.entries,
        opt(row.removed_before.map(|value| value.to_string())),
        opt(row.broken_sequence.map(|value| value.to_string())),
        opt(row.broken_entry_id.map(|id| id.to_string())),
        opt(row.reason.clone()),
        opt(row.checkpoint_sequence.map(|value| value.to_string())),
    )
}

fn mac(key: &DataKey, tenant: TenantKey, row: &Verification) -> String {
    hex(&hmac_sha256(key.bytes(), signed_text(tenant, row).as_bytes()))
}

/// Dòng chưa có lần kiểm nào của khách `tenant`.
fn blank(tenant: TenantKey) -> Verification {
    Verification {
        tenant_id: tenant,
        requested_at: None,
        requested_by: None,
        checked_at: None,
        status: None,
        entries: 0,
        removed_before: None,
        broken_sequence: None,
        broken_entry_id: None,
        reason: None,
        checkpoint_sequence: None,
        key_id: None,
        mac: None,
    }
}

/// Khoá để đọc lại chữ ký của kết quả đã lưu.
pub(crate) struct Proof {
    /// Mọi khoá chuỗi của khách; `None`: có dòng khoá bị sửa tay nên không mở được cả bộ.
    known: Option<crate::chain::ChainKeys>,
    /// Khoá đang hoạt động; `None`: chính nó bị sửa tay.
    active: Option<DataKey>,
}

impl Proof {
    /// Kết quả `last` do chương trình ghi, chưa ai sửa trong database. Khoá đang hoạt động không mở được thì kết quả lưu
    /// không ký: tin đúng dạng đó, kẻo báo lại ở mọi lần kiểm.
    pub(crate) fn holds(&self, last: &Verification) -> bool {
        match (last.key_id, &last.mac) {
            (Some(id), Some(stored)) => {
                let known = self.known.as_ref().and_then(|known| known.get(&id));
                let key = known.or_else(|| self.active.as_ref().filter(|key| key.id() == id));
                key.is_some_and(|key| {
                    let expected = mac(key, last.tenant_id, last);
                    constant_time_eq(expected.as_bytes(), stored.as_bytes())
                })
            }
            (None, None) => {
                self.active.is_none() && last.reason.as_deref() == Some(crate::chain::KEY_TAMPERED)
            }
            _ => false,
        }
    }
}

/// Lần kiểm trước (`last`) đã thấy chuỗi hỏng ở `sequence` hay trước đó, nên đã báo. Chỉ tin kết quả còn chứng minh được:
/// người sửa database ghi sẵn "đã hỏng" vào dòng kết quả thì không bịt được event.
fn already_told(proof: &Proof, last: &Verification, sequence: Option<i64>) -> bool {
    // Hỏng ở chỗ sớm hơn lần trước là một lần sửa khác. Chỗ muộn hơn thì không: checkpoint so với chuỗi tiến dần, đoạn đầu
    // bị dọn theo thời hạn lưu.
    let earlier = match (sequence, last.broken_sequence) {
        (Some(now), Some(before)) => now < before,
        _ => false,
    };
    proof.holds(last) && last.status.as_deref() == Some("broken") && !earlier
}

impl AuditService {
    /// Người được kiểm chuỗi: `audit.verify` ở nút gốc của khách (kết quả nói về cả khách), không qua API key chỉ bản
    /// ghi đã chọn.
    fn require_verifier(principal: &Principal) -> Result<(), Error> {
        principal.require_at_root(&crate::http::AUDIT_VERIFY)?;
        if principal.has_record_fence() {
            return Err(Error::forbidden(
                "audit.verify_selected_records_key",
                "An API key for selected records cannot check the whole audit log; use a key without that limit.",
            ));
        }
        Ok(())
    }

    /// Xếp một lần kiểm chuỗi của khách `tenant` (job `audit.verify_chain`); đã có job chờ hay chạy thì không xếp thêm. Trả
    /// trạng thái hiện tại (kết quả lần trước, `pending: true`).
    pub(crate) async fn request_verification(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<VerificationResponse, Error> {
        Self::require_verifier(principal)?;
        let jobs = self
            .jobs
            .as_ref()
            .ok_or_else(|| Error::internal("the audit job queue is not set up"))?;
        let id = TenantKey::new(tenant.id());
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(blank(id))
            .on_conflict_do_nothing([Verification::TENANT_ID.key()])
            .exec()
            .await?;
        // Khoá dòng: hai yêu cầu cùng lúc chỉ xếp một job; job chạy xong cũng khoá dòng này (xem `record_check`).
        let row = transaction
            .find::<Verification>()
            .for_update()
            .one()
            .await?
            .ok_or_else(|| Error::internal("audit_verification has no row"))?;
        // Mỗi yêu cầu xếp job (không xếp trùng khi đã có job chờ hay chạy) và ghi lúc yêu cầu: tới khi job đang chạy thì
        // job đó thấy yêu cầu mới hơn lúc nó bắt đầu và xếp thêm một lần (`record_check`). Không dựa cờ trên dòng để
        // chống trùng: job vào dead-letter thì cờ có thể còn mãi.
        // Cả hai khoá bận: một job đang chờ chưa bắt đầu sẽ thấy yêu cầu này, hay job đang chạy xếp thêm khi xong.
        enqueue_check(jobs, &transaction, tenant).await?;
        let now = Timestamp::now().truncate_to(TimeUnit::Microsecond);
        transaction
            .update::<Verification>()
            .set(Verification::REQUESTED_AT, Some(now))
            .set(Verification::REQUESTED_BY, Some(principal.user_id()))
            .exec()
            .await?;
        let row = Verification {
            requested_at: Some(now),
            requested_by: Some(principal.user_id()),
            ..row
        };
        transaction.commit().await?;
        self.answer(tenant, row).await
    }

    /// Kết quả lần kiểm gần nhất của khách `tenant` và có lần nào đang chờ không. Chưa kiểm lần nào: `unchecked`.
    pub(crate) async fn verification(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<VerificationResponse, Error> {
        Self::require_verifier(principal)?;
        // Bản mới nhất: bản sao trễ có thể trả kết quả cũ hơn lần vừa chạy xong.
        let row = tenant.db().read_latest().find::<Verification>().one().await?;
        self.answer(tenant, row.unwrap_or_else(|| blank(TenantKey::new(tenant.id())))).await
    }

    /// Câu trả lời từ dòng `row`: chữ ký không khớp (dòng bị sửa ngoài chương trình) thì báo `broken`, không tin kết quả.
    pub(crate) async fn answer(
        &self,
        tenant: &TenantContext,
        row: Verification,
    ) -> Result<VerificationResponse, Error> {
        let mut answer = VerificationResponse {
            status: row.status.clone().unwrap_or_else(|| "unchecked".to_owned()),
            pending: row.requested_at.is_some(),
            requested_at: row.requested_at,
            entries: u64::try_from(row.entries).unwrap_or_default(),
            removed_before: row.removed_before,
            broken_sequence: row.broken_sequence,
            broken_entry_id: row.broken_entry_id,
            reason: row.reason.clone(),
            checkpoint_sequence: row.checkpoint_sequence,
            checked_at: row.checked_at,
        };
        if row.checked_at.is_none() && row.status.is_none() && row.mac.is_none() {
            return Ok(answer);
        }
        let chain = self
            .chain
            .as_ref()
            .ok_or_else(|| Error::internal("the audit chain keys are not set up"))?;
        let id = TenantKey::new(tenant.id());
        let blank_result = |answer: &mut VerificationResponse, status: &str, reason: &str| {
            answer.status = status.to_owned();
            answer.reason = Some(reason.to_owned());
            answer.entries = 0;
            answer.broken_sequence = None;
            answer.broken_entry_id = None;
        };
        // Khoá chuỗi bị sửa tay: kết quả đã lưu không chứng minh được, và chính khoá là bằng chứng bị sửa.
        let known = match crate::chain::keys_to_verify(&chain.keys.for_tenant(tenant)).await? {
            Ok(known) => known,
            Err(reason) => {
                blank_result(&mut answer, "broken", reason);
                return Ok(answer);
            }
        };
        match (row.key_id, &row.mac) {
            (Some(key_id), Some(stored)) => match known.get(&key_id) {
                Some(key) => {
                    if !constant_time_eq(mac(key, id, &row).as_bytes(), stored.as_bytes()) {
                        blank_result(
                            &mut answer,
                            "broken",
                            "the stored result of the last check was changed; request a new check",
                        );
                    }
                }
                // Khoá đã ký đã nghỉ (xoay khoá): không chứng minh được, nhưng không phải bằng chứng bị sửa — coi như
                // chưa kiểm, không bao giờ báo `intact`.
                None => blank_result(
                    &mut answer,
                    "unchecked",
                    "the result of the last check cannot be proven any more (its key was retired); request a new check",
                ),
            },
            // Kết quả không ký vì khoá chuỗi đang hoạt động không mở được lúc lưu (`record_check`), mà khoá nay đã mở
            // được: vẫn hỏng, lý do trung tính — kết quả không ký không chứng minh được gì, kể cả lý do của nó.
            (None, None)
                if row.status.as_deref() == Some("broken")
                    && row.reason.as_deref() == Some(crate::chain::KEY_TAMPERED) =>
            {
                blank_result(&mut answer, "broken", crate::chain::UNSIGNED_RESULT);
            }
            // Có kết quả mà mất chữ ký: chỉ ghi thẳng database mới ra như vậy.
            _ => blank_result(
                &mut answer,
                "broken",
                "the stored result of the last check was changed; request a new check",
            ),
        }
        Ok(answer)
    }

    /// Khoá để đọc lại kết quả đã lưu của khách `tenant`. Chỉ lỗi khi hỏi khoá không được; khoá bị sửa tay thì trống.
    pub(crate) async fn proof(&self, tenant: &TenantContext) -> Result<Proof, Error> {
        let chain = self
            .chain
            .as_ref()
            .ok_or_else(|| Error::internal("the audit chain keys are not set up"))?;
        let keys = chain.keys.for_tenant(tenant);
        let active = crate::chain::unless_tampered(
            crate::chain::active_key(&keys).await,
            crate::chain::KEY_TAMPERED,
        )?;
        Ok(Proof { known: crate::chain::keys_to_verify(&keys).await?.ok(), active: active.ok() })
    }

    /// Chạy một lần kiểm chuỗi của khách `tenant` rồi lưu kết quả đã ký. Yêu cầu tới SAU lúc bắt đầu kiểm (lần kiểm này có
    /// thể không thấy dòng nó muốn kiểm) thì xếp thêm một lần. Vừa phát hiện chuỗi hỏng thì ghi event `audit.chain_broken`.
    pub(crate) async fn record_check(&self, tenant: &TenantContext) -> Result<(), Error> {
        let started = Timestamp::now().truncate_to(TimeUnit::Microsecond);
        let mut outcome = self.check(tenant).await?;
        // Khoá lấy trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi. Khoá đang hoạt động bị
        // sửa tay (không mở được): vẫn lưu kết quả "hỏng", không ký — job thử lại cũng không mở được, kết quả đã lưu
        // phải nói chuỗi hỏng thay vì giữ lần kiểm cũ.
        let proof = self.proof(tenant).await?;
        let key = proof.active.as_ref();
        if key.is_none() {
            tracing::warn!(tenant = %tenant.id(), "the active audit chain key does not open; the check result is stored unsigned");
            outcome.status = "broken";
            outcome.reason = Some(crate::chain::KEY_TAMPERED.to_owned());
        }
        let id = TenantKey::new(tenant.id());
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(blank(id))
            .on_conflict_do_nothing([Verification::TENANT_ID.key()])
            .exec()
            .await?;
        let current = transaction
            .find::<Verification>()
            .for_update()
            .one()
            .await?
            .ok_or_else(|| Error::internal("audit_verification has no row"))?;
        let again = current.requested_at.is_some_and(|at| at > started);
        if again && let Some(jobs) = &self.jobs {
            // Chính job này còn giữ một khoá tới khi xong: xếp ở khoá kia. Cả hai khoá đều bận (hai job chạy cùng lúc, cả
            // hai bắt đầu trước yêu cầu này) thì xếp một job không khoá: nó chỉ thấy được sau khi transaction này commit,
            // nên bắt đầu sau yêu cầu. Mỗi job xong xếp nhiều nhất một job như vậy.
            if !enqueue_check(jobs, &transaction, tenant).await? {
                jobs.enqueue(&transaction, tenant, &VerifyChain {}, EnqueueOptions::default())
                    .await?;
            }
        }
        let mut row = Verification {
            requested_at: if again { current.requested_at } else { None },
            requested_by: if again { current.requested_by } else { None },
            checked_at: Some(Timestamp::now().truncate_to(TimeUnit::Microsecond)),
            status: Some(outcome.status.to_owned()),
            entries: outcome.entries,
            removed_before: outcome.removed_before,
            broken_sequence: outcome.broken_sequence,
            broken_entry_id: outcome.broken_entry_id,
            reason: outcome.reason,
            checkpoint_sequence: outcome.checkpoint_sequence,
            key_id: key.map(DataKey::id),
            ..blank(id)
        };
        row.mac = key.map(|key| mac(key, id, &row));
        // Dòng kết quả đã khoá: hai lần kiểm cùng lúc chỉ một lần báo.
        if outcome.status == "broken"
            && !already_told(&proof, &current, row.broken_sequence)
            && let (Some(outbox), Some(checked_at)) = (&self.outbox, row.checked_at)
        {
            let event = ChainBroken { broken_sequence: row.broken_sequence, checked_at };
            outbox.record(&transaction, tenant, Actor::system(), None, &event).await?;
        }
        transaction
            .update::<Verification>()
            .set(Verification::REQUESTED_AT, row.requested_at)
            .set(Verification::REQUESTED_BY, row.requested_by)
            .set(Verification::CHECKED_AT, row.checked_at)
            .set(Verification::STATUS, row.status.clone())
            .set(Verification::ENTRIES, row.entries)
            .set(Verification::REMOVED_BEFORE, row.removed_before)
            .set(Verification::BROKEN_SEQUENCE, row.broken_sequence)
            .set(Verification::BROKEN_ENTRY_ID, row.broken_entry_id)
            .set(Verification::REASON, row.reason.clone())
            .set(Verification::CHECKPOINT_SEQUENCE, row.checkpoint_sequence)
            .set(Verification::KEY_ID, row.key_id)
            .set(Verification::MAC, row.mac.clone())
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(tenant = %tenant.id(), status = outcome.status, "audit chain checked");
        Ok(())
    }

    /// Kiểm chuỗi băm của khách `tenant` trên một bức ảnh nhất quán, rồi so với checkpoint mới nhất ngoài database
    /// (có nơi lưu thì). Chỉ đọc.
    async fn check(&self, tenant: &TenantContext) -> Result<Outcome, Error> {
        let chain = self
            .chain
            .as_ref()
            .ok_or_else(|| Error::internal("the audit chain keys are not set up"))?;
        let keys = chain.keys.for_tenant(tenant);
        // Checkpoint đọc TRƯỚC khi mở snapshot (như bước kiểm của doctor): checkpoint ghi trong lúc snapshot mở có thể ở
        // số thứ tự snapshot chưa thấy — so nó sẽ báo nhầm "chuỗi bị cắt".
        let anchor = chain.anchors.get();
        let latest = match &anchor {
            Some(anchor) => anchor.latest(tenant.id()).await?,
            None => None,
        };
        let id = autoxide_kernel::db::TenantKey::new(tenant.id());
        // Đầu chuỗi trên database chính, đọc sau checkpoint và trước snapshot: snapshot đọc từ bản sao (có thể trễ) —
        // checkpoint vượt đầu chuỗi snapshot thấy mà database chính đã tới thì là bản sao trễ, không phải chuỗi bị cắt.
        let primary_head = tenant
            .db()
            .read_latest()
            .find::<crate::entity::ChainHead>()
            .filter(crate::entity::ChainHead::TENANT_ID.eq(id))
            .filter(crate::entity::ChainHead::NAME.eq(crate::chain::HEAD.to_owned()))
            .one()
            .await?
            .map_or(0, |head| head.sequence);
        let snapshot = tenant.db().begin_snapshot().await?;
        let outcome = Self::verify_in(&snapshot, &keys, id, latest.as_ref(), primary_head).await;
        snapshot.finish().await?;
        let (verdict, checkpoint_sequence, removed_before) = outcome?;
        // Vị trí trong chuỗi tính cả phần đã xoá theo thời hạn lưu; số dòng chỉ tính phần còn giữ.
        let removed = removed_before.unwrap_or(0);
        Ok(match verdict {
            crate::chain::Verdict::Intact(last) => Outcome {
                status: "intact",
                entries: (i64::try_from(last).unwrap_or(i64::MAX) - removed).max(0),
                removed_before,
                broken_sequence: None,
                broken_entry_id: None,
                reason: None,
                checkpoint_sequence,
            },
            crate::chain::Verdict::Broken { sequence, id, reason } => {
                tracing::warn!(tenant = %tenant.id(), sequence, reason, "audit chain broken");
                // Số dòng còn nguyên trước chỗ hỏng (hỏng ở checkpoint: dòng checkpoint phủ không còn như lúc ký).
                Outcome {
                    status: "broken",
                    entries: (sequence - 1 - removed).max(0),
                    removed_before,
                    broken_sequence: Some(sequence),
                    broken_entry_id: id,
                    reason: Some(reason.to_owned()),
                    checkpoint_sequence,
                }
            }
        })
    }

    /// Phần đọc trong snapshot của [`check`](Self::check): kết quả kiểm chuỗi, số thứ tự checkpoint đã so và mốc neo
    /// của đoạn đã xoá theo thời hạn lưu.
    async fn verify_in<H: autoxide_kernel::db::Handle>(
        snapshot: &H,
        keys: &autoxide_kernel::unstable::security::DataKeysOn,
        tenant: autoxide_kernel::db::TenantKey,
        latest: Option<&autoxide_kernel::unstable::security::Checkpoint>,
        primary_head: i64,
    ) -> Result<(crate::chain::Verdict, Option<i64>, Option<i64>), Error>
    where
        autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
    {
        use crate::entity::ChainHead;
        let head = snapshot
            .find::<ChainHead>()
            .filter(ChainHead::TENANT_ID.eq(tenant))
            .filter(ChainHead::NAME.eq(crate::chain::HEAD.to_owned()))
            .one()
            .await?;
        let removed = head.as_ref().and_then(|head| head.pruned_to);
        if head.is_none() {
            let broken = crate::chain::Verdict::Broken {
                sequence: 1,
                id: None,
                reason: "the head of the chain is missing",
            };
            return Ok((broken, None, removed));
        }
        // Khoá đọc SAU khi mở snapshot: có đủ khoá của mọi dòng snapshot thấy. Khoá bị sửa tay: chuỗi hỏng, có lý do.
        let known = match crate::chain::keys_to_verify(keys).await? {
            Ok(known) => known,
            Err(reason) => {
                let broken = crate::chain::Verdict::Broken {
                    sequence: removed.map_or(1, |pruned| pruned + 1),
                    id: None,
                    reason,
                };
                return Ok((broken, None, removed));
            }
        };
        let verdict = crate::chain::verify(snapshot, tenant, &known).await?;
        let Some(checkpoint) = latest else { return Ok((verdict, None, removed)) };
        let seen = match verdict {
            crate::chain::Verdict::Intact(count) => i64::try_from(count).unwrap_or(i64::MAX),
            crate::chain::Verdict::Broken { .. } => {
                return Ok((verdict, Some(checkpoint.sequence), removed));
            }
        };
        if checkpoint.sequence > seen && checkpoint.sequence <= primary_head {
            // Bản sao đọc chưa tới checkpoint mà database chính đã tới: chưa so được lần này.
            return Ok((verdict, None, removed));
        }
        let sign_keys = match crate::anchor::sign_keys_to_verify(keys).await? {
            Ok(sign_keys) => sign_keys,
            Err(reason) => {
                let broken = crate::chain::Verdict::Broken {
                    sequence: checkpoint.sequence,
                    id: None,
                    reason,
                };
                return Ok((broken, Some(checkpoint.sequence), removed));
            }
        };
        if let Some(reason) = crate::anchor::check(snapshot, tenant, checkpoint, &sign_keys).await?
        {
            let broken =
                crate::chain::Verdict::Broken { sequence: checkpoint.sequence, id: None, reason };
            return Ok((broken, Some(checkpoint.sequence), removed));
        }
        Ok((verdict, Some(checkpoint.sequence), removed))
    }
}
