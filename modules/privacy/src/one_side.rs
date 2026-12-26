//! Rút câu trả lời đồng ý của MỘT bên (chính chủ thể, hay cha mẹ / người giám hộ), giữ nguyên bên kia. Người ta rút thì luôn rút cả hai
//! (`consent::append`); ở đây là lúc chỉ câu trả lời của một bên không còn tính: người lạ đã đưa ra nó (`takeover.rs`), hay
//! nó có trước yêu cầu rút đang đóng còn bên kia trả lời sau (`request_closing.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::consent::Recorder;
use crate::entity::{Consent, ConsentState, Purpose};
use crate::events::{self, ConsentSnapshot};
use crate::service::PrivacyService;

/// Bên có câu trả lời bị rút.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Subject,
    Guardian,
}

/// Vì sao rút, như ghi trong sổ.
#[derive(Clone, Copy)]
pub(crate) struct Why<'a> {
    pub channel: &'a str,
    pub evidence: &'a str,
}

/// Ghi kèm bằng chứng của dòng sổ rút lời của một bên.
const ONLY_THIS_PARTY: &str = "only this party's consent";

impl PrivacyService {
    /// Rút câu trả lời của bên `side` trong `state` (đọc trong `transaction`, sau khi giữ `consent::answer_key`): dòng sổ, trạng thái,
    /// event, như mọi lần rút.
    pub(crate) async fn withdraw_side(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        by: Recorder<'_>,
        state: &ConsentState,
        side: Side,
        why: Why<'_>,
    ) -> Result<(), Error> {
        let at = Timestamp::now();
        let update = transaction.update::<ConsentState>().set(ConsentState::REFUSED_AT, Some(at));
        let mut left = state.clone();
        let update = match side {
            Side::Subject => update
                .set(ConsentState::GRANTED, false)
                .set(ConsentState::CHANNEL, why.channel.to_owned())
                .set(ConsentState::UPDATED_AT, at),
            Side::Guardian => update
                .set(ConsentState::GUARDIAN_GRANTED, false)
                .set(ConsentState::GUARDIAN_UPDATED_AT, Some(at)),
        };
        match side {
            Side::Subject => left.granted = false,
            Side::Guardian => left.guardian_granted = false,
        }
        update.filter(ConsentState::ID.eq(state.id)).exec().await?;
        let agent = by.agent();
        let version = match side {
            Side::Subject => state.notice_version,
            Side::Guardian => state.guardian_notice_version.unwrap_or(state.notice_version),
        };
        let record = Consent {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: state.user_id,
            purpose_id: state.purpose_id,
            notice_version: version,
            granted: false,
            channel: why.channel.to_owned(),
            recorded_by: by.user_id(),
            // Lần rút thường kết thúc cả hai lời: dòng này nói rõ chỉ lời của `party` bị rút, để sổ dựng lại được trạng thái.
            evidence: Some(format!("{} ({ONLY_THIS_PARTY})", why.evidence)),
            recorded_at: at,
            party: match side {
                Side::Subject => "subject".to_owned(),
                Side::Guardian => "guardian".to_owned(),
            },
            guardian_relation: None,
            guardian_name: None,
            proof_until: None,
            by_agent: agent.is_some(),
            agent_credential_id: agent.and_then(Principal::credential_id),
            approval_id: None,
            approved_by: None,
        };
        transaction.insert(record.clone()).exec().await?;
        let purpose = transaction.find::<Purpose>().filter(Purpose::ID.eq(state.purpose_id));
        let purpose = purpose
            .one()
            .await?
            .ok_or_else(|| Error::internal("privacy: a consent without its purpose"))?;
        let subject = crate::subjects::subject_for_share(transaction, state.user_id).await?;
        let kind = subject.as_ref().map_or(crate::subjects::USER, |subject| subject.kind.as_str());
        let mut snapshot = ConsentSnapshot::of(&record, kind, &purpose.key);
        // Lời của bên kia đủ để đồng ý còn tính: module nghe event không được dừng.
        snapshot.consent_remains = crate::consent::needs_consent(&purpose)
            && crate::consent::counts_for(&purpose, &left, self.requires(subject.as_ref()));
        let event = events::ConsentRecorded(Change::created(snapshot));
        let name = events::purpose_subject(state.purpose_id);
        self.outbox.record(transaction, tenant, by.actor(), name, &event).await
    }
}
