//! Định danh (KYC, Luật TMĐT 122/2025 Điều 17 — cần đối chiếu): hồ sơ theo đối tượng (người dùng,
//! nút, email, mã của module gọi), lượt xác thực ở nhà cung cấp (VNeID, eKYC), callback có chữ ký, duyệt
//! tay, cổng chặn theo quy tắc `kyc.required_activities`, hết hạn.
//!
//! Lưu tối thiểu (Luật 91/2025): kết quả, mã tham chiếu, tên đã xác thực, băm + 4 số cuối của số giấy
//! tờ. Không lưu ảnh khuôn mặt, dữ liệu sinh trắc học, số giấy tờ đầy đủ.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Handle, InTenant, Queries as _, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::identity::{
    OutcomeStatus, PartyType, VerificationMethod, VerificationOutcome, VerificationRequest,
    VerificationSession, verification_disabled,
};
use autoxide_kernel::job::{EnqueueOptions, Job};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Activity, KycSession, KycStatus, Subject};
use crate::entity::{kyc_attempt, kyc_callback, kyc_profile};
use crate::events;
use crate::permissions::{KYC_READ, KYC_REVIEW, KYC_SUBMIT};
use crate::service::{ComplianceService, now, require_session};

mod jobs;
pub(crate) use jobs::{DormantKycCleanup, ExpiryJob, ProcessJob};

type Profile = kyc_profile::Model;
type Attempt = kyc_attempt::Model;
type Callback = kyc_callback::Model;

pub(crate) const KYC_PROCESS: &str = "compliance.kyc_process";
pub(crate) const KYC_EXPIRY: &str = "compliance.kyc_expiry";

pub(crate) fn kyc_not_found() -> Error {
    Error::not_found("compliance.kyc_not_found", "There is no such identity verification profile.")
}

pub(crate) fn kyc_state_invalid(status: &str) -> Error {
    Error::conflict(
        "compliance.kyc_state_invalid",
        "The identity verification profile is `{status}`; this cannot be done now.",
    )
    .with_param("status", status)
}

fn kyc_required(activity: Activity, status: &str) -> Error {
    Error::new(
        ErrorKind::Forbidden,
        "compliance.kyc_required",
        "A verified identity is required to {activity}; the verification profile is `{profile_status}`.",
    )
    .with_param("activity", activity.as_str())
    .with_param("profile_status", status)
}

/// Địa chỉ quay về đã được tin: kiểm theo danh sách của khách khi người gọi API gửi
/// ([`ComplianceService::start_caller_session`]), hay do module gọi qua `KycGate` lấy từ cấu hình máy chủ
/// ([`ReturnUrl::from_module`]). Kiểu riêng để đường gọi mới không truyền nhầm chuỗi chưa kiểm.
pub(crate) struct ReturnUrl(String);

impl ReturnUrl {
    /// Địa chỉ module khác truyền qua `KycGate`: trách nhiệm của module đó (vd `plans` lấy từ
    /// `AUTOXIDE_PLANS_SIGNUP_RETURN_URL` của người vận hành), không phải chuỗi của người gọi API.
    pub(crate) fn from_module(url: String) -> Self {
        ReturnUrl(url)
    }
}

/// Thân của callback giả mà sandbox tự ghi sau `start` (không có nhà cung cấp thật nào gửi).
const SANDBOX_CALLBACK: &str = r#"{"sandbox":true}"#;

/// Job xử lý một callback đã lưu.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ProcessCallback {
    pub callback_id: Uuid,
}

impl Job for ProcessCallback {
    const KIND: &'static str = KYC_PROCESS;
}

/// Băm số giấy tờ đã chuẩn hoá (chỉ chữ và số, chữ hoa) và 4 ký tự cuối.
pub(crate) fn document_fingerprint(number: &str) -> (String, String) {
    let normalized: String = number
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let last4 = normalized.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    (autoxide_kernel::secret::sha256(&format!("compliance-document|{normalized}")), last4)
}

fn profile_payload(row: &Profile) -> Value {
    json!({
        "profile_id": row.id, "subject_kind": row.subject_kind, "subject_id": row.subject_id,
        "status": row.status, "reason_code": row.reason_code, "expires_at": row.expires_at,
    })
}

fn subject_of(row: &Profile) -> Option<String> {
    Some(format!("compliance.kyc_profile:{}", row.id))
}

/// Khoá hồ sơ `id` của khách trong transaction (Postgres `FOR UPDATE`; SQLite vốn một bên ghi); không có → 404.
async fn lock_profile(transaction: &TenantTx, id: Uuid) -> Result<Profile, Error> {
    transaction
        .find::<Profile>()
        .filter(Profile::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(kyc_not_found)
}

impl ComplianceService {
    async fn find_profile<H: Handle<Access = InTenant>>(
        handle: &H,
        subject: &Subject,
    ) -> Result<Option<Profile>, Error> {
        let (kind, id) = subject.columns();
        handle
            .find::<Profile>()
            .filter(Profile::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(Profile::SUBJECT_ID.eq(id))
            .one()
            .await
    }

    /// Hồ sơ của `subject`, mở (`draft`) nếu chưa có.
    pub(crate) async fn open_profile(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        party: PartyType,
    ) -> Result<Profile, Error> {
        let db = tenant.db();
        if let Some(found) = Self::find_profile(&db.read(), subject).await? {
            return Ok(found);
        }
        let (kind, id) = subject.columns();
        let at = now();
        let transaction = db.begin_write().await?;
        transaction
            .insert(Profile {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                subject_kind: kind.to_owned(),
                subject_id: id,
                party_type: party.as_str().to_owned(),
                status: "draft".to_owned(),
                method: None,
                provider: None,
                provider_reference: None,
                verified_name: None,
                document_kind: None,
                document_hash: None,
                document_last4: None,
                assurance: None,
                document_files: "[]".to_owned(),
                info_request: None,
                verified_at: None,
                expires_at: None,
                reason_code: None,
                reviewed_by: None,
                review_note: None,
                verified_document_hash: None,
                birth_date: None,
                address: None,
                representative_name: None,
                document_country: None,
                document_expires_on: None,
                created_at: at,
                updated_at: at,
            })
            .on_conflict_do_nothing([
                Profile::TENANT_ID.key(),
                Profile::SUBJECT_KIND.key(),
                Profile::SUBJECT_ID.key(),
            ])
            .exec()
            .await?;
        let found = Self::find_profile(&transaction, subject).await?;
        transaction.commit().await?;
        found.ok_or_else(|| Error::internal("a KYC profile vanished"))
    }

    /// Như [`start_session`](Self::start_session), với `return_url` do NGƯỜI GỌI API gửi (REST, MCP): nhà cung cấp
    /// chuyển TRÌNH DUYỆT của người xác minh về đây, nên chỉ nhận địa chỉ của chính khách — tên miền đã xác minh
    /// (https) hay origin khai ở `compliance.kyc.return_origins` — như `return_url` của thanh toán (L-11). Sai thì 422 trên ô `return_url`.
    pub(crate) async fn start_caller_session(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        profile_id: Uuid,
        method: Option<VerificationMethod>,
        return_url: Option<String>,
    ) -> Result<KycSession, Error> {
        let return_url = match return_url {
            Some(url) => Some(ReturnUrl(self.allowed_return_url(tenant, &url).await?)),
            None => None,
        };
        self.start_session(tenant, actor, profile_id, method, return_url).await
    }

    async fn allowed_return_url(&self, tenant: &TenantContext, url: &str) -> Result<String, Error> {
        use autoxide_kernel::tenancy::ReturnUrlProblem;
        let listed = self.settings.get(tenant, &crate::config::KYC_RETURN_ORIGINS).await?;
        let checked = autoxide_kernel::unstable::tenancy::check_return_url(
            tenant,
            url,
            self.domains.as_deref(),
            listed.as_ref().map(|value| value.as_str()),
        )
        .await?;
        match checked {
            Ok(normalized) => Ok(normalized),
            Err(ReturnUrlProblem::Format) => Err(Error::validation(vec![FieldError::new(
                "return_url",
                "format",
                "must be an http(s) URL of at most 2000 characters",
            )])),
            Err(ReturnUrlProblem::NotAllowed) => Err(Error::validation(vec![FieldError::new(
                "return_url",
                "compliance.return_url_not_allowed",
                "must be on one of this tenant's own addresses: a verified domain (https) or an origin \
                 listed in the tenant setting `compliance.kyc.return_origins`",
            )])),
        }
    }

    /// Bắt đầu một lượt xác thực ở nhà cung cấp cho hồ sơ `profile_id`. `return_url` đã được tin: kiểm ở
    /// [`start_caller_session`](Self::start_caller_session), hay đến từ cấu hình máy chủ qua `KycGate`.
    pub(crate) async fn start_session(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        profile_id: Uuid,
        method: Option<VerificationMethod>,
        return_url: Option<ReturnUrl>,
    ) -> Result<KycSession, Error> {
        let verifier = self.verifier.clone().ok_or_else(verification_disabled)?;
        let return_url = return_url.map(|url| url.0);
        let method = match method {
            Some(method) => method,
            None => *verifier.methods().first().ok_or_else(verification_disabled)?,
        };
        if !verifier.methods().contains(&method) || method == VerificationMethod::Manual {
            return Err(Error::validation(vec![FieldError::new(
                "method",
                "unsupported",
                "is not a method of the identity provider",
            )]));
        }
        let db = tenant.db();
        let attempt_id = Uuid::now_v7();
        let (outbox, provider) = (&self.outbox, verifier.provider());
        let profile = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let row = lock_profile(&transaction, profile_id).await?;
                if matches!(row.status.as_str(), "verified" | "revoked") {
                    return Err(kyc_state_invalid(&row.status));
                }
                transaction
                    .insert(Attempt {
                        id: attempt_id,
                        tenant_id: TenantKey::new(tenant.id()),
                        profile_id: row.id,
                        method: method.as_str().to_owned(),
                        provider: provider.to_owned(),
                        provider_reference: attempt_id.to_string(),
                        status: "pending".to_owned(),
                        result_code: None,
                        created_at: now(),
                        completed_at: None,
                    })
                    .exec()
                    .await?;
                let mut saved = row;
                saved.status = "pending".to_owned();
                saved.method = Some(method.as_str().to_owned());
                saved.provider = Some(provider.to_owned());
                saved.info_request = None;
                saved.updated_at = now();
                transaction
                    .update::<Profile>()
                    .set(Profile::STATUS, saved.status.clone())
                    .set(Profile::METHOD, saved.method.clone())
                    .set(Profile::PROVIDER, saved.provider.clone())
                    .set(Profile::INFO_REQUEST, None)
                    .set(Profile::UPDATED_AT, saved.updated_at)
                    .filter(Profile::ID.eq(saved.id))
                    .exec()
                    .await?;
                let event = events::KycSubmitted(profile_payload(&saved));
                outbox.record(&transaction, tenant, actor, subject_of(&saved), &event).await?;
                transaction.commit().await?;
                Ok(saved)
            })
            .await?;
        // Ngoài transaction: gọi nhà cung cấp.
        let party = PartyType::parse(&profile.party_type).unwrap_or(PartyType::Individual);
        let request =
            VerificationRequest::new(tenant.id(), attempt_id, party, method).return_url(return_url);
        let session = verifier.start(request).await?;
        let reference = session.provider_reference().to_owned();
        let transaction = db.begin_write().await?;
        transaction
            .update::<Attempt>()
            .set(Attempt::PROVIDER_REFERENCE, reference.clone())
            .filter(Attempt::ID.eq(attempt_id))
            .exec()
            .await?;
        transaction
            .update::<Profile>()
            .set(Profile::PROVIDER_REFERENCE, Some(reference.clone()))
            .filter(Profile::ID.eq(profile.id))
            .exec()
            .await?;
        // Sandbox: không nhà cung cấp thật nào gửi callback ký cho lượt giả, nên lượt đứng `pending` mãi. Ghi một
        // callback giả rồi xếp đúng job xử lý callback: job hỏi `fetch` (lớp bọc sandbox của kernel trả kết quả
        // giả, quyết theo khách) và áp như lượt thật. Khách thật không đi nhánh này.
        if tenant.is_sandbox() && matches!(session, VerificationSession::Pending { .. }) {
            let callback_id = Uuid::now_v7();
            transaction
                .insert(Callback {
                    id: callback_id,
                    tenant_id: TenantKey::new(tenant.id()),
                    provider: provider.to_owned(),
                    provider_reference: reference,
                    body: SANDBOX_CALLBACK.to_owned(),
                    received_at: now(),
                    processed_at: None,
                })
                .exec()
                .await?;
            self.jobs
                .enqueue(
                    &transaction,
                    tenant,
                    &ProcessCallback { callback_id },
                    EnqueueOptions::default(),
                )
                .await?;
        }
        transaction.commit().await?;
        let (kind, url, token, expires_at) = match session {
            VerificationSession::Redirect { url, expires_at, .. } => {
                ("redirect", Some(url), None, Some(expires_at))
            }
            VerificationSession::Sdk { token, expires_at, .. } => {
                ("sdk", None, Some(token), Some(expires_at))
            }
            VerificationSession::Pending { .. } => ("pending", None, None, None),
        };
        Ok(KycSession {
            profile_id: profile.id,
            attempt_id,
            kind: kind.to_owned(),
            url,
            token,
            expires_at,
        })
    }

    /// Nhận callback của nhà cung cấp: kiểm chữ ký, lưu nguyên văn, xếp job xử lý.
    pub(crate) async fn receive_callback(
        &self,
        tenant: &TenantContext,
        provider: &str,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<(), Error> {
        let verifier = self.verifier.clone().ok_or_else(verification_disabled)?;
        if verifier.provider() != provider {
            return Err(verification_disabled());
        }
        let outcome = verifier.verify_signed_callback(headers, body).await?;
        let transaction = tenant.db().begin_write().await?;
        let id = Uuid::now_v7();
        transaction
            .insert(Callback {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                provider: provider.to_owned(),
                provider_reference: outcome.provider_reference.clone(),
                body: String::from_utf8_lossy(body).into_owned(),
                received_at: now(),
                processed_at: None,
            })
            .exec()
            .await?;
        self.jobs
            .enqueue(
                &transaction,
                tenant,
                &ProcessCallback { callback_id: id },
                EnqueueOptions::default(),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Xử lý callback đã lưu (job): hỏi lại nhà cung cấp kết quả của lượt rồi áp vào hồ sơ.
    pub(crate) async fn process_callback(
        &self,
        tenant: &TenantContext,
        callback_id: Uuid,
    ) -> Result<(), Error> {
        let db = tenant.db();
        // Đọc trên kết nối ghi như trước (một transaction ghi ngắn): thấy ngay callback vừa lưu.
        let transaction = db.begin_write().await?;
        let found =
            transaction.find::<Callback>().filter(Callback::ID.eq(callback_id)).one().await?;
        transaction.commit().await?;
        let Some(callback) = found else {
            return Ok(());
        };
        if callback.processed_at.is_some() {
            return Ok(());
        }
        let verifier = self.verifier.clone().ok_or_else(verification_disabled)?;
        let outcome = verifier.fetch(tenant.id(), &callback.provider_reference).await?;
        self.apply_outcome(tenant, &callback.provider, outcome).await?;
        let transaction = db.begin_write().await?;
        transaction
            .update::<Callback>()
            .set(Callback::PROCESSED_AT, Some(now()))
            .filter(Callback::ID.eq(callback_id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Áp kết quả của nhà cung cấp vào lượt thử và hồ sơ. Gọi lại vô hại.
    pub(crate) async fn apply_outcome(
        &self,
        tenant: &TenantContext,
        provider: &str,
        outcome: VerificationOutcome,
    ) -> Result<(), Error> {
        if outcome.status == OutcomeStatus::Pending {
            return Ok(());
        }
        let valid_days = self.kyc_valid_days(tenant).await?;
        let (outbox, outcome) = (&self.outbox, &outcome);
        // Hai hồ sơ cùng một giấy tờ xác thực cùng lúc: bên sau vướng unique của
        // `verified_document_hash` (Postgres chờ bên trước commit rồi báo trùng) → chạy lại, lần này
        // thấy bên kia đã `verified` và chuyển hồ sơ sang chờ người duyệt.
        for _ in 0..3 {
            let applied =
                Self::apply_outcome_once(outbox, tenant, provider, outcome, valid_days).await?;
            if applied {
                return Ok(());
            }
        }
        Err(Error::internal(
            "a KYC outcome kept clashing with another profile of the same document",
        ))
    }

    /// Một lượt của [`Self::apply_outcome`]. `false`: vướng unique của giấy tờ, cần chạy lại.
    async fn apply_outcome_once(
        outbox: &autoxide_kernel::event::Outbox,
        tenant: &TenantContext,
        provider: &str,
        outcome: &VerificationOutcome,
        valid_days: i64,
    ) -> Result<bool, Error> {
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(attempt) = transaction
                .find::<Attempt>()
                .filter(Attempt::PROVIDER.eq(provider.to_owned()))
                .filter(Attempt::PROVIDER_REFERENCE.eq(outcome.provider_reference.clone()))
                .one()
                .await?
            else {
                return Ok(true);
            };
            if attempt.status != "pending" {
                return Ok(true);
            }
            let profile = lock_profile(&transaction, attempt.profile_id).await?;
            // Đọc lại lượt xác thực sau khi khoá hồ sơ: hai callback cùng lượt chạy cùng
            // lúc thì bên sau chờ khoá, rồi thấy lượt đã xong và thôi — không thì Postgres cho
            // cả hai cùng thấy `pending` ở câu đọc trên, cùng ghi và phát event hai lần.
            let still_pending = transaction
                .find::<Attempt>()
                .filter(Attempt::ID.eq(attempt.id))
                .one()
                .await?
                .is_some_and(|row| row.status == "pending");
            if !still_pending {
                return Ok(true);
            }
            let at = now();
            // Kết quả muộn của lượt cũ: hồ sơ không còn chờ lượt này (đã duyệt tay, bị thu hồi,
            // từ chối, hay đã mở lượt mới) thì chỉ ghi lượt là `superseded`, không đụng hồ sơ —
            // trước đây nó xác thực lại hồ sơ vừa bị thu hồi (cả hai DB).
            let latest = transaction
                .find::<Attempt>()
                .filter(Attempt::PROFILE_ID.eq(profile.id))
                .order_desc(Attempt::ID)
                .one()
                .await?
                .map(|row| row.id);
            if profile.status != "pending" || latest != Some(attempt.id) {
                let result_code = match &outcome.status {
                    OutcomeStatus::Rejected { reason_code } => Some(reason_code.clone()),
                    _ => None,
                };
                transaction
                    .update::<Attempt>()
                    .set(Attempt::STATUS, "superseded".to_owned())
                    .set(Attempt::RESULT_CODE, result_code)
                    .set(Attempt::COMPLETED_AT, Some(at))
                    .filter(Attempt::ID.eq(attempt.id))
                    .exec()
                    .await?;
                transaction.commit().await?;
                return Ok(true);
            }
            // `saved` là hồ sơ sau khi ghi (dựng trong Rust); `update` chỉ ghi đúng các cột đã đổi.
            let mut saved = profile.clone();
            let mut update = transaction.update::<Profile>();
            let (attempt_status, result_code) = match &outcome.status {
                OutcomeStatus::Verified => {
                    let fingerprint = outcome.document_number.as_deref().map(document_fingerprint);
                    // Cùng giấy tờ đã xác thực cho đối tượng khác: chờ người duyệt.
                    let duplicate = match &fingerprint {
                        Some((hash, _)) => {
                            transaction
                                .find::<Profile>()
                                .filter(Profile::DOCUMENT_HASH.eq(Some(hash.clone())))
                                .filter(Profile::STATUS.eq("verified".to_owned()))
                                .filter(Profile::ID.ne(profile.id))
                                .exists()
                                .await?
                        }
                        None => false,
                    };
                    saved.verified_name = outcome.verified_name.clone();
                    saved.document_kind = outcome.document_kind.clone();
                    let hash = fingerprint.as_ref().map(|(hash, _)| hash.clone());
                    saved.document_hash = hash.clone();
                    saved.verified_document_hash = if duplicate { None } else { hash };
                    saved.document_last4 = fingerprint.map(|(_, last4)| last4);
                    saved.assurance = outcome.assurance.clone();
                    update = update
                        .set(Profile::VERIFIED_NAME, saved.verified_name.clone())
                        .set(Profile::DOCUMENT_KIND, saved.document_kind.clone())
                        .set(Profile::DOCUMENT_HASH, saved.document_hash.clone())
                        .set(Profile::VERIFIED_DOCUMENT_HASH, saved.verified_document_hash.clone())
                        .set(Profile::DOCUMENT_LAST4, saved.document_last4.clone())
                        .set(Profile::ASSURANCE, saved.assurance.clone());
                    // Mục NĐ 248/2026 Điều 18 nhà cung cấp trả (LG-3c): ghi đè khi có, giữ khi không.
                    let date = |value: Option<autoxide_kernel::time::Date>| {
                        value.map(|date| date.format("%Y-%m-%d"))
                    };
                    let details = [
                        (date(outcome.birth_date), profile.birth_date.clone()),
                        (outcome.address.clone(), profile.address.clone()),
                        (outcome.representative_name.clone(), profile.representative_name.clone()),
                        (outcome.document_country.clone(), profile.document_country.clone()),
                        (date(outcome.document_expires_on), profile.document_expires_on.clone()),
                    ]
                    .map(|(new, old)| new.or(old));
                    let [birth_date, address, representative, country, document_expires_on] =
                        details;
                    saved.birth_date = birth_date;
                    saved.address = address;
                    saved.representative_name = representative;
                    saved.document_country = country;
                    saved.document_expires_on = document_expires_on.clone();
                    update = update
                        .set(Profile::BIRTH_DATE, saved.birth_date.clone())
                        .set(Profile::ADDRESS, saved.address.clone())
                        .set(Profile::REPRESENTATIVE_NAME, saved.representative_name.clone())
                        .set(Profile::DOCUMENT_COUNTRY, saved.document_country.clone())
                        .set(Profile::DOCUMENT_EXPIRES_ON, saved.document_expires_on.clone());
                    if duplicate {
                        saved.status = "pending".to_owned();
                        saved.reason_code = Some("duplicate_document".to_owned());
                        update = update
                            .set(Profile::STATUS, saved.status.clone())
                            .set(Profile::REASON_CODE, saved.reason_code.clone());
                    } else {
                        saved.status = "verified".to_owned();
                        saved.reason_code = None;
                        saved.verified_at = Some(at);
                        // Hồ sơ không sống lâu hơn giấy tờ đã dùng để xác thực.
                        saved.expires_at = crate::kyc_details::capped_expiry(
                            Some(
                                outcome
                                    .expires_at
                                    .unwrap_or(at + Duration::from_hours(24 * valid_days)),
                            ),
                            document_expires_on.as_deref(),
                        );
                        update = update
                            .set(Profile::STATUS, saved.status.clone())
                            .set(Profile::REASON_CODE, None)
                            .set(Profile::VERIFIED_AT, saved.verified_at)
                            .set(Profile::EXPIRES_AT, saved.expires_at);
                    }
                    ("verified", None)
                }
                OutcomeStatus::Rejected { reason_code } => {
                    saved.status = "rejected".to_owned();
                    saved.reason_code = Some(reason_code.clone());
                    update = update
                        .set(Profile::STATUS, saved.status.clone())
                        .set(Profile::REASON_CODE, saved.reason_code.clone());
                    ("rejected", Some(reason_code.clone()))
                }
                OutcomeStatus::Pending => return Ok(true),
            };
            saved.updated_at = at;
            let written =
                update.set(Profile::UPDATED_AT, at).filter(Profile::ID.eq(saved.id)).exec().await;
            match written {
                Ok(_) => {}
                Err(error) if is_unique_violation(&error) => return Ok(false),
                Err(error) => return Err(error),
            }
            transaction
                .update::<Attempt>()
                .set(Attempt::STATUS, attempt_status.to_owned())
                .set(Attempt::RESULT_CODE, result_code)
                .set(Attempt::COMPLETED_AT, Some(at))
                .filter(Attempt::ID.eq(attempt.id))
                .exec()
                .await?;
            match saved.status.as_str() {
                "verified" => {
                    let event = events::KycVerified(profile_payload(&saved));
                    outbox
                        .record(&transaction, tenant, Actor::system(), subject_of(&saved), &event)
                        .await?;
                }
                "rejected" => {
                    let event = events::KycRejected(profile_payload(&saved));
                    outbox
                        .record(&transaction, tenant, Actor::system(), subject_of(&saved), &event)
                        .await?;
                }
                _ => {}
            }
            transaction.commit().await?;
            Ok(true)
        })
        .await
    }

    // ---- Duyệt tay ---------------------------------------------------------------------------

    /// Gửi giấy tờ (ID file của module `files`) để người duyệt xem — cách xác thực tay.
    pub(crate) async fn submit_documents(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        profile_id: Uuid,
        files: Vec<Uuid>,
    ) -> Result<Profile, Error> {
        if files.is_empty() || files.len() > 10 {
            return Err(Error::validation(vec![FieldError::new(
                "file_ids",
                "count",
                "must have 1 to 10 files",
            )]));
        }
        let db = tenant.db();
        let outbox = &self.outbox;
        let files = serde_json::to_string(&files).map_err(Error::internal)?;
        let files = &files;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = lock_profile(&transaction, profile_id).await?;
            if matches!(row.status.as_str(), "verified" | "revoked") {
                return Err(kyc_state_invalid(&row.status));
            }
            let mut saved = row;
            saved.status = "pending".to_owned();
            saved.method = Some("manual".to_owned());
            saved.document_files = files.clone();
            saved.info_request = None;
            saved.updated_at = now();
            transaction
                .update::<Profile>()
                .set(Profile::STATUS, saved.status.clone())
                .set(Profile::METHOD, saved.method.clone())
                .set(Profile::DOCUMENT_FILES, saved.document_files.clone())
                .set(Profile::INFO_REQUEST, None)
                .set(Profile::UPDATED_AT, saved.updated_at)
                .filter(Profile::ID.eq(saved.id))
                .exec()
                .await?;
            let event = events::KycSubmitted(profile_payload(&saved));
            outbox.record(&transaction, tenant, actor, subject_of(&saved), &event).await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Người duyệt quyết định hồ sơ `id` (`approve` / `reject` / `revoke` / `request_info`).
    pub(crate) async fn review(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        decision: Decision,
    ) -> Result<Profile, Error> {
        principal.require(&KYC_REVIEW)?;
        require_session(principal)?;
        let valid_days = self.kyc_valid_days(tenant).await?;
        let db = tenant.db();
        let (outbox, decision) = (&self.outbox, &decision);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = lock_profile(&transaction, id).await?;
            let at = now();
            let mut saved = row.clone();
            saved.reviewed_by = Some(principal.user_id());
            saved.updated_at = at;
            let mut update = transaction
                .update::<Profile>()
                .set(Profile::REVIEWED_BY, saved.reviewed_by)
                .set(Profile::UPDATED_AT, at);
            let allowed = match decision {
                Decision::Approve => {
                    matches!(row.status.as_str(), "pending" | "needs_info" | "draft")
                }
                Decision::Reject(..) => {
                    matches!(row.status.as_str(), "pending" | "needs_info" | "draft")
                }
                Decision::Revoke(..) => row.status == "verified",
                Decision::RequestInfo { .. } => {
                    matches!(row.status.as_str(), "pending" | "draft")
                }
            };
            if !allowed {
                return Err(kyc_state_invalid(&row.status));
            }
            match decision {
                Decision::Approve => {
                    // Duyệt tay không nhận khoá giấy tờ (`verified_document_hash`): người duyệt
                    // được quyết cả hồ sơ trùng giấy tờ (`duplicate_document`).
                    saved.status = "verified".to_owned();
                    saved.reason_code = None;
                    saved.review_note = None;
                    saved.verified_at = Some(at);
                    saved.expires_at = crate::kyc_details::capped_expiry(
                        Some(at + Duration::from_hours(24 * valid_days)),
                        row.document_expires_on.as_deref(),
                    );
                    update = update
                        .set(Profile::STATUS, saved.status.clone())
                        .set(Profile::REASON_CODE, None)
                        .set(Profile::REVIEW_NOTE, None)
                        .set(Profile::VERIFIED_AT, saved.verified_at)
                        .set(Profile::EXPIRES_AT, saved.expires_at);
                    if row.method.is_none() {
                        saved.method = Some("manual".to_owned());
                        update = update.set(Profile::METHOD, saved.method.clone());
                    }
                }
                Decision::Reject(reason, note) => {
                    saved.status = "rejected".to_owned();
                    saved.reason_code = Some(reason.clone());
                    saved.review_note = note.clone();
                    update = update
                        .set(Profile::STATUS, saved.status.clone())
                        .set(Profile::REASON_CODE, saved.reason_code.clone())
                        .set(Profile::REVIEW_NOTE, saved.review_note.clone());
                }
                Decision::Revoke(reason, note) => {
                    saved.status = "revoked".to_owned();
                    saved.verified_document_hash = None;
                    saved.reason_code = Some(reason.clone());
                    saved.review_note = note.clone();
                    update = update
                        .set(Profile::STATUS, saved.status.clone())
                        .set(Profile::VERIFIED_DOCUMENT_HASH, None)
                        .set(Profile::REASON_CODE, saved.reason_code.clone())
                        .set(Profile::REVIEW_NOTE, saved.review_note.clone());
                }
                Decision::RequestInfo { fields, message } => {
                    saved.status = "needs_info".to_owned();
                    saved.info_request =
                        Some(json!({"fields": fields, "message": message}).to_string());
                    update = update
                        .set(Profile::STATUS, saved.status.clone())
                        .set(Profile::INFO_REQUEST, saved.info_request.clone());
                }
            }
            update.filter(Profile::ID.eq(saved.id)).exec().await?;
            let actor = Actor::from(principal);
            let subject = subject_of(&saved);
            let payload = profile_payload(&saved);
            match decision {
                Decision::Approve => {
                    outbox
                        .record(&transaction, tenant, actor, subject, &events::KycVerified(payload))
                        .await?
                }
                Decision::Reject(..) => {
                    outbox
                        .record(&transaction, tenant, actor, subject, &events::KycRejected(payload))
                        .await?
                }
                Decision::Revoke(..) => {
                    outbox
                        .record(&transaction, tenant, actor, subject, &events::KycRevoked(payload))
                        .await?
                }
                Decision::RequestInfo { .. } => {
                    outbox
                        .record(
                            &transaction,
                            tenant,
                            actor,
                            subject,
                            &events::KycInfoRequested(payload),
                        )
                        .await?;
                }
            }
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    // ---- Đọc ---------------------------------------------------------------------------------

    pub(crate) async fn profile_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Profile, Error> {
        principal.require(&KYC_READ)?;
        tenant
            .db()
            .read()
            .find::<Profile>()
            .filter(Profile::ID.eq(id))
            .one()
            .await?
            .ok_or_else(kyc_not_found)
    }

    /// Tên chủ thể trước khi xác minh, theo lô qua sổ đối tượng của kernel: tài khoản (`auth.user`)
    /// và nút tổ chức (`organizations.unit`). Loại chưa có bộ tra hay lỗi thì bỏ qua — tên chỉ để
    /// hiển thị, không chặn danh sách.
    pub(crate) async fn subject_names(
        &self,
        tenant: &TenantContext,
        rows: &[Profile],
    ) -> std::collections::HashMap<(String, String), String> {
        let mut names = std::collections::HashMap::new();
        for (subject_kind, resource_kind) in [("user", "auth.user"), ("org", "organizations.unit")]
        {
            let ids: Vec<String> = rows
                .iter()
                .filter(|row| row.subject_kind == subject_kind)
                .map(|row| row.subject_id.clone())
                .collect();
            if ids.is_empty() || !self.resources.knows(resource_kind) {
                continue;
            }
            match self.resources.resolve_many(tenant, resource_kind, &ids, None).await {
                Ok(found) => {
                    for (id, resource) in found {
                        names.insert((subject_kind.to_owned(), id), resource.title);
                    }
                }
                Err(error) => {
                    tracing::warn!(kind = resource_kind, error = %error, "cannot read subject names");
                }
            }
        }
        names
    }

    pub(crate) async fn list_profiles(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<Profile>, Error> {
        principal.require(&KYC_READ)?;
        let read = tenant.db().read();
        let mut select = read.find::<Profile>();
        if let Some(status) = status {
            select = select.filter(Profile::STATUS.eq(status));
        }
        select.page(Profile::ID, page).await
    }

    /// Hồ sơ của nút `org` (mở nếu chưa có) — cần `compliance.kyc.submit` ở nút đó.
    pub(crate) async fn open_org_profile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: OrgId,
        party: PartyType,
    ) -> Result<Profile, Error> {
        principal.require(&KYC_SUBMIT)?;
        principal
            .require_at(
                &tenant.db().read(),
                &KYC_SUBMIT,
                autoxide_kernel::access::OrgTarget::new(org, None),
            )
            .await?;
        self.open_profile(tenant, &Subject::Org(org), party).await
    }

    /// Hồ sơ `id` mà người gọi được nộp: hồ sơ của chính họ, hay của nút họ có `compliance.kyc.submit`.
    pub(crate) async fn submittable(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Profile, Error> {
        let row = tenant
            .db()
            .read()
            .find::<Profile>()
            .filter(Profile::ID.eq(id))
            .one()
            .await?
            .ok_or_else(kyc_not_found)?;
        match row.subject_kind.as_str() {
            "user" if row.subject_id == principal.user_id().to_string() => Ok(row),
            "org" => {
                principal.require(&KYC_SUBMIT)?;
                let org = row
                    .subject_id
                    .parse::<Uuid>()
                    .map(OrgId::from_uuid)
                    .map_err(|_| kyc_not_found())?;
                principal
                    .require_at(
                        &tenant.db().read(),
                        &KYC_SUBMIT,
                        autoxide_kernel::access::OrgTarget::new(org, None),
                    )
                    .await
                    .map_err(|error| {
                        if error.code() == "org_out_of_scope" { kyc_not_found() } else { error }
                    })?;
                Ok(row)
            }
            _ => Err(kyc_not_found()),
        }
    }

    /// Trạng thái và hồ sơ định danh của chính người gọi.
    pub(crate) async fn my_kyc(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(String, Option<Profile>), Error> {
        let row =
            Self::find_profile(&tenant.db().read(), &Subject::User(principal.user_id())).await?;
        let status = self.kyc_status(tenant, &Subject::User(principal.user_id())).await?;
        Ok((status.status, row))
    }

    // ---- Cổng ------------------------------------------------------------------------------

    /// Thân quy tắc `kyc.required_activities` đang có hiệu lực; `None` khi vùng pháp lý không có quy tắc này
    /// (không bắt buộc định danh). Thân không phải JSON (quy tắc nhập hỏng) là lỗi, không coi là "không bắt
    /// buộc": cổng không được mở khi không đọc được luật (fail-closed, luật số hai).
    async fn kyc_rule(&self, tenant: &TenantContext) -> Result<Option<Value>, Error> {
        let Some(row) = self.rule_for(tenant, "kyc.required_activities", Timestamp::now()).await?
        else {
            return Ok(None);
        };
        serde_json::from_str::<Value>(&row.body).map(Some).map_err(|error| {
            tracing::error!(rule_version = row.version, %error, "the kyc.required_activities rule body is not JSON");
            Error::internal(format!(
                "the rule kyc.required_activities version {} is not valid JSON: {error}",
                row.version
            ))
        })
    }

    /// Số ngày một định danh còn hiệu lực (`valid_days` của quy tắc, mặc định 730 khi quy tắc không ghi).
    async fn kyc_valid_days(&self, tenant: &TenantContext) -> Result<i64, Error> {
        Ok(self
            .kyc_rule(tenant)
            .await?
            .and_then(|body| body["valid_days"].as_i64())
            .filter(|days| *days > 0)
            .unwrap_or(730))
    }

    /// Hồ sơ của `subject` (đọc).
    async fn profile_row(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Option<Profile>, Error> {
        Self::find_profile(&tenant.db().read(), subject).await
    }

    /// Ghi mục NĐ 248/2026 Điều 18 người duyệt đã đối chiếu (`input` đã kiểm ở `kyc_details`): trường trống giữ
    /// giá trị cũ; hồ sơ đã xác thực mà hạn giấy tờ ngắn hơn thì hạn hồ sơ rút theo. Hồ sơ bị thu hồi: không ghi.
    pub(crate) async fn save_details(
        &self,
        tenant: &TenantContext,
        reviewer: Uuid,
        id: Uuid,
        input: &crate::kyc_details::SellerDetails,
    ) -> Result<Profile, Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = lock_profile(&transaction, id).await?;
            if row.status == "revoked" {
                return Err(kyc_state_invalid(&row.status));
            }
            let mut saved = row.clone();
            let keep = |new: &Option<String>, old: &Option<String>| new.clone().or(old.clone());
            let expires_on = keep(&input.document_expires_on, &row.document_expires_on);
            saved.birth_date = keep(&input.birth_date, &row.birth_date);
            saved.address = keep(&input.address, &row.address);
            saved.representative_name = keep(&input.representative_name, &row.representative_name);
            saved.document_country = keep(&input.document_country, &row.document_country);
            let mut update = transaction
                .update::<Profile>()
                .set(Profile::BIRTH_DATE, saved.birth_date.clone())
                .set(Profile::ADDRESS, saved.address.clone())
                .set(Profile::REPRESENTATIVE_NAME, saved.representative_name.clone())
                .set(Profile::DOCUMENT_COUNTRY, saved.document_country.clone());
            if row.status == "verified" {
                saved.expires_at =
                    crate::kyc_details::capped_expiry(row.expires_at, expires_on.as_deref());
                update = update.set(Profile::EXPIRES_AT, saved.expires_at);
            }
            saved.document_expires_on = expires_on;
            saved.reviewed_by = Some(reviewer);
            saved.updated_at = now();
            update
                .set(Profile::DOCUMENT_EXPIRES_ON, saved.document_expires_on.clone())
                .set(Profile::REVIEWED_BY, saved.reviewed_by)
                .set(Profile::UPDATED_AT, saved.updated_at)
                .filter(Profile::ID.eq(saved.id))
                .exec()
                .await?;
            // Audit như các thao tác KYC khác: chỉ tên mục, không giá trị (dữ liệu cá nhân).
            let mut payload = profile_payload(&saved);
            payload["fields"] = json!(input.names());
            let event = events::KycDetailsRecorded(payload);
            outbox
                .record(&transaction, tenant, Actor::user(reviewer), subject_of(&saved), &event)
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    pub(crate) async fn kyc_status(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<KycStatus, Error> {
        Ok(match self.profile_row(tenant, subject).await? {
            Some(row) => {
                let expired = row.status == "verified"
                    && row.expires_at.is_some_and(|at| at <= Timestamp::now());
                KycStatus {
                    status: if expired { "expired".to_owned() } else { row.status },
                    profile_id: Some(row.id),
                    verified_at: row.verified_at,
                    expires_at: row.expires_at,
                }
            }
            None => KycStatus {
                status: "none".to_owned(),
                profile_id: None,
                verified_at: None,
                expires_at: None,
            },
        })
    }

    pub(crate) async fn require_verified(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        activity: Activity,
    ) -> Result<(), Error> {
        let Some(rule) = self.kyc_rule(tenant).await? else { return Ok(()) };
        if rule[activity.as_str()].as_bool() != Some(true) {
            return Ok(());
        }
        let status = self.kyc_status(tenant, subject).await?;
        if status.status != "verified" {
            return Err(kyc_required(activity, &status.status));
        }
        if activity != Activity::Sell {
            return Ok(());
        }
        // Bán: hồ sơ phải có đủ mục NĐ 248/2026 Điều 18 mà quy tắc đang có hiệu lực đòi (LG-3c).
        let row = self.profile_row(tenant, subject).await?.ok_or_else(kyc_not_found)?;
        let missing = crate::kyc_details::missing_for_sale(&rule, &row);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(kyc_required(activity, "incomplete").with_param("missing", missing.join(", ")))
        }
    }
}

/// Quyết định của người duyệt.
#[derive(Debug, Clone)]
pub(crate) enum Decision {
    Approve,
    /// Mã lý do, ghi chú cho người được duyệt.
    Reject(String, Option<String>),
    Revoke(String, Option<String>),
    RequestInfo {
        fields: Vec<String>,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bam_so_giay_to_khong_phu_thuoc_dinh_dang() {
        let (a, last4) = document_fingerprint("001 099-012345");
        let (b, _) = document_fingerprint("001099012345");
        assert_eq!(a, b);
        assert_eq!(last4, "2345");
        assert_ne!(a, document_fingerprint("001099012346").0);
    }
}
