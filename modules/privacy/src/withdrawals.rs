//! Rút đồng ý không cần đăng nhập, cho người không có tài khoản: link trong thư mang một token; bấm là rút (Luật
//! 91/2025/QH15 Điều 4 khoản 4 — không gây khó khăn cho việc thực hiện quyền; Điều 10 khoản 1–3 — quyền rút, yêu cầu ở
//! định dạng kiểm chứng được; Nghị định 356/2025/NĐ-CP Điều 5 khoản 2).
//!
//! Token = `v1.<ID chủ thể>.<ID mục đích>.<HMAC>`, HMAC-SHA256 bằng khoá dẫn xuất riêng cho khách: không lưu gì, không
//! hết hạn (một link rút trong thư cũ vẫn phải dùng được), sang khách khác thì không mở được. Token chỉ RÚT được, không
//! bao giờ đồng ý: ai cầm được nó (thư bị chuyển tiếp) chỉ làm được điều chủ thể luôn có quyền làm. Gọi lại an toàn:
//! thêm một dòng rút, trạng thái không đổi. Đổi khoá gốc: token cũ còn dùng được khi khoá cũ còn giữ
//! (`AUTOXIDE_SECRET_KEY_PREVIOUS`).
//!
//! Cùng file: hợp đồng `SubjectConsents` của kernel cho mọi module, và `api::Subjects` cho module trong repo.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::{CurrentNotice, Subject as Person, SubjectConsent, SubjectConsents};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use uuid::Uuid;

use crate::consent::{ConsentInput, Guardian, LINK_CHANNEL, Party, Recorder};
use crate::entity::{ConsentState, Purpose};
use crate::permissions::CONSENTS_RECORD;
use crate::purposes::{purpose_key_not_found, purpose_not_found};
use crate::service::{PrivacyService, staff};
use crate::subjects::Identifier;

/// Mục đích của khoá ký token (dẫn xuất riêng cho từng khách).
const WITHDRAWAL_KEY: &str = "autoxide/privacy/withdrawal/v1";
const VERSION: &str = "v1";

fn message(subject_id: Uuid, purpose_id: Uuid) -> Vec<u8> {
    let mut message = b"privacy-withdrawal\n".to_vec();
    message.extend_from_slice(subject_id.as_bytes());
    message.extend_from_slice(purpose_id.as_bytes());
    message
}

fn invalid_token() -> Error {
    Error::bad_request(
        "privacy.invalid_withdrawal_token",
        "This withdrawal link is not valid. Use the link from the mail as it is, or ask the sender to withdraw your \
         consent.",
    )
}

impl PrivacyService {
    /// Token rút đồng ý của chủ thể `subject_id` với mục đích `purpose_id` (luôn cùng một chuỗi cho cùng cặp).
    pub(crate) async fn withdrawal_token(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
        purpose_id: Uuid,
    ) -> Result<String, Error> {
        let key = self.secrets.derive_for(tenant.id(), WITHDRAWAL_KEY).await?;
        let tag = hex(&hmac_sha256(&key, &message(subject_id, purpose_id)));
        Ok(format!("{VERSION}.{}.{}.{tag}", subject_id.simple(), purpose_id.simple()))
    }

    /// Nhân sự lấy token rút đồng ý để gửi cho chủ thể `subject_id`. Cần `privacy.consents.record` ở nút gốc.
    pub(crate) async fn withdrawal_token_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        subject_id: Uuid,
        purpose_id: Uuid,
    ) -> Result<String, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let read = tenant.db().read();
        if read.find::<Purpose>().filter(Purpose::ID.eq(purpose_id)).one().await?.is_none() {
            return Err(purpose_not_found(purpose_id));
        }
        self.withdrawal_token(tenant, subject_id, purpose_id).await
    }

    /// Rút đồng ý theo token của link (không đăng nhập). Rút cả đồng ý của người đó lẫn của cha mẹ / người giám hộ:
    /// không biết ai bấm. Trả mục đích và lúc rút (bấm lại: lúc rút trước đó). Đã rút rồi thì chỉ làm mới `refused_at`, không thêm dòng sổ hay event
    /// (bấm lại link không làm phình sổ) — đủ để lần đồng ý agent xin trước đó không được ghi nữa. Chưa từng trả lời thì ghi
    /// một lần từ chối. Chủ thể hay tài khoản đã xoá thì không ghi gì.
    pub(crate) async fn withdraw_by_token(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<(Purpose, Timestamp), Error> {
        let (subject_id, purpose_id) = self.verify(tenant, token).await?;
        // Người đã từng trả lời thì không cần tra tài khoản: lỗi hay độ trễ ở module tài khoản không được cản lần rút.
        let answered = tenant
            .db()
            .read_latest()
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(subject_id))
            .filter(ConsentState::PURPOSE_ID.eq(purpose_id))
            .one()
            .await?
            .is_some();
        // Hỏi trước transaction ghi: module tài khoản tự đọc database của nó. Đã trả lời mà dòng trạng thái biến mất trước
        // khi khoá được (vừa bị xoá) thì cũng là "không biết": không ghi lại gì về người đó.
        let known = !answered
            && match self.require_someone(tenant, subject_id).await {
                Ok(()) => true,
                Err(error) if error.code() == "privacy.subject_not_found" => false,
                // Chưa hỏi được (module tài khoản hay một database lỗi): rút thì luôn ghi, không bắt người đó thử lại. Job ở dưới hỏi lại
                // và dọn nếu tài khoản không còn.
                Err(error) => {
                    tracing::warn!(%error, "a withdrawal is recorded before the account could be checked");
                    true
                }
            };
        let transaction = tenant.db().begin_write().await?;
        // Chưa có dòng trạng thái thì không có gì để khoá: nhiều lần bấm đầu tiên cùng lúc xếp hàng ở đây.
        transaction.lock_key(&crate::consent::answer_key(subject_id)).await?;
        let purpose = transaction
            .find::<Purpose>()
            .filter(Purpose::ID.eq(purpose_id))
            .one()
            .await?
            .ok_or_else(|| purpose_not_found(purpose_id))?;
        let erased = crate::subjects::subject_for_share(&transaction, subject_id)
            .await?
            .is_some_and(|subject| subject.erased_at.is_some());
        let state = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(subject_id))
            .filter(ConsentState::PURPOSE_ID.eq(purpose_id))
            .for_update()
            .one()
            .await?;
        // Tài khoản đã xoá (dòng trạng thái đã dọn): link cũ không được tạo lại dữ liệu của người đó. Còn trạng thái thì vẫn
        // rút như thường, dù lần tra tài khoản trả gì.
        if erased || (state.is_none() && !known) {
            return Ok((purpose, state.map_or_else(Timestamp::now, |state| state.updated_at)));
        }
        if let Some(state) = state.filter(|state| !state.granted && !state.guardian_granted) {
            transaction
                .update::<ConsentState>()
                .set(ConsentState::REFUSED_AT, Some(Timestamp::now()))
                .filter(ConsentState::ID.eq(state.id))
                .exec()
                .await?;
            transaction.commit().await?;
            return Ok((purpose, state.updated_at));
        }
        let input = ConsentInput {
            purpose_id,
            granted: false,
            notice_version: 0,
            channel: LINK_CHANNEL.to_owned(),
            evidence: None,
            party: Party::Link,
        };
        let state = self.append(&transaction, tenant, Recorder::Public, subject_id, input).await?;
        // Chưa từng trả lời: chỉ dựa vào lần hỏi tài khoản ở trên, nên hỏi lại. Đã từng thì việc xoá tài khoản thấy dòng trạng thái.
        if known {
            self.settle_later(&transaction, tenant, subject_id).await?;
        }
        transaction.commit().await?;
        Ok((purpose, state.state.updated_at))
    }

    /// `(chủ thể, mục đích)` của một token đúng chữ ký của khách này (khoá hiện tại hay khoá cũ còn giữ).
    async fn verify(&self, tenant: &TenantContext, token: &str) -> Result<(Uuid, Uuid), Error> {
        let mut parts = token.trim().split('.');
        let (Some(VERSION), Some(subject), Some(purpose), Some(tag), None) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid_token());
        };
        let (Ok(subject_id), Ok(purpose_id)) = (subject.parse::<Uuid>(), purpose.parse::<Uuid>())
        else {
            return Err(invalid_token());
        };
        let keys = self.secrets.verification_keys_for(tenant.id(), WITHDRAWAL_KEY).await?;
        let message = message(subject_id, purpose_id);
        let known = keys.iter().any(|key| {
            constant_time_eq(hex(&hmac_sha256(key, &message)).as_bytes(), tag.as_bytes())
        });
        if known { Ok((subject_id, purpose_id)) } else { Err(invalid_token()) }
    }

    /// ID chủ thể của `subject` theo hợp đồng cho module khác, chỉ tra (không đăng ký). `None`: chưa từng đăng ký.
    async fn known_subject(
        &self,
        tenant: &TenantContext,
        subject: &Person,
    ) -> Result<Option<Uuid>, Error> {
        if let Person::User(id) = subject {
            return Ok(Some(*id));
        }
        let identifier = Identifier::of(subject)?;
        Ok(self.find_subject(tenant, &identifier).await?.map(|found| found.subject_id))
    }

    async fn purpose_by_key(&self, tenant: &TenantContext, key: &str) -> Result<Purpose, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Purpose>()
            .filter(Purpose::KEY.eq(key.to_owned()))
            .one()
            .await?
            .ok_or_else(|| purpose_key_not_found(key))
    }
}

/// Hợp đồng `SubjectConsents` của kernel: cùng quy tắc với REST (`consent::counts_for`, hạn chế / phản đối).
#[autoxide_kernel::async_trait]
impl SubjectConsents for PrivacyService {
    async fn current_notice(
        &self,
        tenant: &TenantContext,
        purpose: &str,
    ) -> Result<CurrentNotice, Error> {
        let notice = self.notice_in_use(tenant, purpose).await?;
        let needs_consent = notice.legal_basis == crate::rules::CONSENT_BASIS;
        Ok(CurrentNotice::new(notice.version, notice.text)
            .sensitive(notice.sensitive)
            .needs_consent(needs_consent))
    }

    async fn has_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Person,
        purpose: &str,
    ) -> Result<bool, Error> {
        let Some(subject_id) = self.known_subject(tenant, subject).await? else {
            // Mục đích sai khoá vẫn báo lỗi, như `has_consent`. Chưa đăng ký thì không có đồng ý, cũng không có yêu cầu
            // hạn chế nào: mục đích không dựa trên đồng ý thì xử lý được, như `has_consent` với một ID bất kỳ.
            let found = self.purpose_by_key(tenant, purpose).await?;
            return Ok(!crate::consent::needs_consent(&found) && crate::consent::in_force(&found));
        };
        self.consent_counts(tenant, subject_id, purpose).await
    }

    async fn record_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Person,
        consent: SubjectConsent,
    ) -> Result<bool, Error> {
        let purpose = self.purpose_by_key(tenant, &consent.purpose).await?;
        let subject_id = crate::api::Subjects::subject_id(self, tenant, subject).await?;
        let input = ConsentInput {
            purpose_id: purpose.id,
            granted: consent.granted_version.is_some(),
            // Lần rút không nêu phiên bản: `append` ghi phiên bản đang dùng.
            notice_version: consent.granted_version.unwrap_or_default(),
            channel: consent.channel.as_str().to_owned(),
            evidence: consent.evidence,
            party: consent.guardian.map_or(Party::Subject, |guardian| {
                Party::Guardian(Guardian::new(guardian.relation.as_str(), guardian.name))
            }),
        };
        let state = self.record_consent_by_module(tenant, subject_id, input).await?;
        // Hạn chế / phản đối của chủ thể (nếu có) vẫn chặn: trả đúng điều `has_subject_consent` sẽ trả.
        if !state.effective {
            return Ok(false);
        }
        self.consent_counts(tenant, subject_id, &purpose.key).await
    }

    async fn withdrawal_token(
        &self,
        tenant: &TenantContext,
        subject: &Person,
        purpose: &str,
    ) -> Result<String, Error> {
        let purpose = self.purpose_by_key(tenant, purpose).await?;
        let subject_id = crate::api::Subjects::subject_id(self, tenant, subject).await?;
        PrivacyService::withdrawal_token(self, tenant, subject_id, purpose.id).await
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::Subjects for PrivacyService {
    async fn subject_id(&self, tenant: &TenantContext, subject: &Person) -> Result<Uuid, Error> {
        if let Person::User(id) = subject {
            return Ok(*id);
        }
        let identifier = Identifier::of(subject)?;
        let settle = crate::subjects::Settle::Never;
        Ok(self.resolve(tenant, Actor::system(), &identifier, settle).await?.subject_id)
    }

    async fn request_token(
        &self,
        tenant: &TenantContext,
        subject: &Person,
    ) -> Result<String, Error> {
        Ok(self.request_token_by_module(tenant, subject).await?.token)
    }

    async fn record_birth_date(
        &self,
        tenant: &TenantContext,
        subject: &Person,
        birth_date: autoxide_kernel::time::Date,
    ) -> Result<(), Error> {
        self.record_birth_date_by_module(tenant, subject, birth_date).await
    }
}
