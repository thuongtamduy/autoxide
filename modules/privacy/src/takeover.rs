//! Đồng ý do người khác đặt trên tài khoản của chủ thể: nghe `auth.access_revoked` (hợp đồng
//! `autoxide_kernel::unstable::accounts`) lý do `locked_out` — tài khoản bị khoá hết cửa vào vì người lạ có thể đã giữ nó
//! (chủ hộp thư nhận lại tài khoản kẻ khác tự đăng ký bằng email của mình, báo "không phải tôi", SCIM đổi email).
//!
//! Đồng ý chỉ có hiệu lực khi do chủ thể tự nguyện đưa ra, biết rõ nội dung (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15
//! Điều 9 khoản 1, 2): đồng ý ghi trên tài khoản trước lúc khoá có thể là của người đã giữ tài khoản, không phải ý chí
//! của chủ thể. Mọi đồng ý ĐANG CÓ HIỆU LỰC ghi từ trước lúc đó bị vô hiệu: sổ đồng ý thêm một dòng rút đồng ý kênh
//! [`VOIDED_CHANNEL`] (người ghi: hệ thống, bằng chứng: event), trạng thái hiện tại thành "không đồng ý", event
//! `privacy.consent_recorded` báo module khác — không xoá dòng nào của sổ (bằng chứng, Nghị định 356/2025/NĐ-CP Điều 6).
//! Chủ thể đồng ý lại sau khi nhận tài khoản nếu muốn. Đồng ý ghi SAU lúc khoá (chủ thể đã nhận lại tài khoản) giữ
//! nguyên, kể cả khi event tới muộn; nhận lại cùng event không đổi gì. Lý do khác (`disabled`, `sessions_revoked`…)
//! không phải dấu hiệu người lạ: bỏ qua.
//!
//! Chỉ khi module bật: module tắt chỉ nghe `auth.user_deleted` (hợp đồng của chế độ nghỉ).

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Purpose};
use crate::events::{self, ConsentSnapshot};
use crate::service::PrivacyService;

/// Kênh của dòng sổ vô hiệu một đồng ý không do chủ thể đưa ra.
pub(crate) const VOIDED_CHANNEL: &str = "voided";

/// Lý do của `auth.access_revoked` khiến đồng ý ghi trước đó bị vô hiệu.
const TAKEN_OVER: &str = "locked_out";

/// Bằng chứng ghi kèm dòng sổ: event đã dẫn tới nó.
const EVIDENCE: &str = "auth.access_revoked: locked_out";

/// Nghe `auth.access_revoked`.
pub(crate) struct AccessRevokedListener(pub Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl EventHandler for AccessRevokedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = autoxide_kernel::unstable::accounts::revoked_user(event) else {
            return Ok(());
        };
        let reason = event.payload.get("after").and_then(|after| after.get("reason"));
        if reason.and_then(|reason| reason.as_str()) != Some(TAKEN_OVER) {
            return Ok(());
        }
        self.0.void_consents_before(&event.tenant, user_id, event.occurred_at).await
    }
}

impl PrivacyService {
    /// Vô hiệu mọi đồng ý đang có hiệu lực của `user_id` ghi trước hay đúng lúc `before`, trong một transaction.
    pub(crate) async fn void_consents_before(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        before: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Xếp hàng với lần đồng ý đang ghi: chủ thể vừa đồng ý lại thì thấy ở sổ, không vô hiệu nhầm.
        transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
        // Lúc đồng ý lấy ở sổ: mốc của dòng trạng thái có thể được dời về sau để giữ thứ tự (`Stops::next_answer`).
        let kept: BTreeSet<Uuid> = transaction
            .find::<Consent>()
            .filter(Consent::USER_ID.eq(user_id))
            .filter(Consent::GRANTED.eq(true))
            .filter(Consent::PARTY.eq("subject".to_owned()))
            .filter(Consent::RECORDED_AT.gt(before))
            .all()
            .await?
            .into_iter()
            .map(|record| record.purpose_id)
            .collect();
        let states = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::GRANTED.eq(true))
            // Khoá dòng theo cùng thứ tự với `subjects::void_for_representative`.
            .order_asc(ConsentState::ID)
            .all()
            .await?;
        let mut voided = 0usize;
        for state in states.into_iter().filter(|state| !kept.contains(&state.purpose_id)) {
            let at = Timestamp::now();
            let changed = transaction
                .update::<ConsentState>()
                .set(ConsentState::GRANTED, false)
                .set(ConsentState::CHANNEL, VOIDED_CHANNEL.to_owned())
                .set(ConsentState::UPDATED_AT, at)
                .set(ConsentState::REFUSED_AT, Some(at))
                .filter(ConsentState::ID.eq(state.id))
                .filter(ConsentState::GRANTED.eq(true))
                .exec()
                .await?;
            if changed == 0 {
                continue;
            }
            let record = Consent {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                user_id,
                purpose_id: state.purpose_id,
                notice_version: state.notice_version,
                granted: false,
                channel: VOIDED_CHANNEL.to_owned(),
                recorded_by: None,
                evidence: Some(EVIDENCE.to_owned()),
                recorded_at: at,
                party: "subject".to_owned(),
                guardian_relation: None,
                guardian_name: None,
                proof_until: None,
                by_agent: false,
                agent_credential_id: None,
                approval_id: None,
                approved_by: None,
            };
            transaction.insert(record.clone()).exec().await?;
            let purpose_key = transaction
                .find::<Purpose>()
                .filter(Purpose::ID.eq(state.purpose_id))
                .one()
                .await?
                .map(|purpose| purpose.key)
                .unwrap_or_default();
            let snapshot = ConsentSnapshot::of(&record, crate::subjects::USER, &purpose_key);
            let event = events::ConsentRecorded(Change::created(snapshot));
            let subject = events::purpose_subject(state.purpose_id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            voided += 1;
        }
        transaction.commit().await?;
        if voided > 0 {
            tracing::warn!(
                user_id = %user_id,
                voided,
                "consents recorded before the account was locked out were voided"
            );
        }
        Ok(())
    }
}
