//! Sổ đồng ý theo mục đích (Luật Bảo vệ dữ liệu cá nhân 91/2025, NĐ 356/2025 — cần đối chiếu): mỗi
//! (đối tượng, mục đích, phạm vi, kênh) một trạng thái `granted` / `withdrawn`, mỗi lần đổi thêm một bản
//! ghi bằng chứng (chỉ thêm, không trùng theo `source_ref`). Email / số điện thoại khoá bằng SHA-256;
//! giá trị gốc giữ để gửi tin, bỏ khi xoá theo yêu cầu.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantLatest};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Consent, ConsentEvidence, ConsentKey, ConsentSubject};
use crate::entity::{consent, consent_record};
use crate::events;
use crate::service::{ComplianceService, now};

/// (`subject_kind`, `subject_key`, `subject_value`, `user_id`) của đối tượng đồng ý.
pub(crate) fn subject_columns(
    subject: &ConsentSubject,
) -> (&'static str, String, Option<String>, Option<Uuid>) {
    match subject {
        ConsentSubject::User(id) => ("user", id.to_string(), None, Some(*id)),
        ConsentSubject::Email(email) => {
            let email = email.trim().to_lowercase();
            (
                "email",
                autoxide_kernel::secret::sha256(&format!("consent-email|{email}")),
                Some(email),
                None,
            )
        }
        ConsentSubject::Phone(phone) => (
            "phone",
            autoxide_kernel::secret::sha256(&format!("consent-phone|{phone}")),
            Some(phone.clone()),
            None,
        ),
    }
}

pub(crate) fn describe_consent(row: &consent::Model) -> Consent {
    Consent {
        id: row.id,
        purpose: row.purpose.clone(),
        scope: row.scope.clone(),
        channel: row.channel.clone(),
        state: row.state.clone(),
        granted_at: row.granted_at,
        withdrawn_at: row.withdrawn_at,
        subject_value: row.subject_value.clone(),
        user_id: row.user_id,
    }
}

/// Số khoá đối tượng mỗi query của `granted_many` (giữ số tham số dưới trần của SQLite / Postgres).
const MANY_BATCH: usize = 500;

/// Độ dài tối đa của câu đã hiển thị khi xin đồng ý (bằng chứng).
const EVIDENCE_TEXT_MAX: usize = 5000;
/// Độ dài tối đa của phiên bản câu đó.
const EVIDENCE_VERSION_MAX: usize = 100;

/// Một lần đổi trạng thái đồng ý.
struct Change<'a> {
    /// `grant` hay `withdraw`.
    action: &'static str,
    evidence: serde_json::Value,
    source: &'a str,
    source_ref: &'a str,
}

fn check_key(key: &ConsentKey) -> Result<(), Error> {
    let mut problems = Vec::new();
    if !(1..=64).contains(&key.purpose.len()) {
        problems.push(FieldError::new("purpose", "length", "must be 1 to 64 characters"));
    }
    if key.scope.len() > 100 {
        problems.push(FieldError::new("scope", "length", "must be at most 100 characters"));
    }
    if !["", "email", "sms", "zns", "push", "in_app"].contains(&key.channel.as_str()) {
        problems.push(FieldError::new(
            "channel",
            "invalid",
            "must be empty, `email`, `sms`, `zns`, `push` or `in_app`",
        ));
    }
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

impl ComplianceService {
    /// Đổi trạng thái đồng ý (`grant` / `withdraw`), gọi lại cùng `source_ref` → không ghi thêm.
    async fn change_consent(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        subject: &ConsentSubject,
        key: &ConsentKey,
        change: Change<'_>,
    ) -> Result<Consent, Error> {
        let Change { action, evidence, source, source_ref } = change;
        check_key(key)?;
        if source_ref.is_empty() || source_ref.len() > 200 {
            return Err(Error::validation(vec![FieldError::new(
                "source_ref",
                "length",
                "must be 1 to 200 characters",
            )]));
        }
        let (kind, subject_key, value, user_id) = subject_columns(subject);
        let db = tenant.db();
        let (outbox, evidence) = (&self.outbox, &evidence);
        let (subject_key, value) = (&subject_key, &value);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let at = now();
            transaction
                .insert(consent::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    subject_kind: kind.to_owned(),
                    subject_key: subject_key.clone(),
                    subject_value: value.clone(),
                    user_id,
                    purpose: key.purpose.clone(),
                    scope: key.scope.clone(),
                    channel: key.channel.clone(),
                    state: "withdrawn".to_owned(),
                    granted_at: None,
                    withdrawn_at: None,
                    updated_at: at,
                })
                .on_conflict_do_nothing([
                    consent::Model::TENANT_ID.key(),
                    consent::Model::SUBJECT_KIND.key(),
                    consent::Model::SUBJECT_KEY.key(),
                    consent::Model::PURPOSE.key(),
                    consent::Model::SCOPE.key(),
                    consent::Model::CHANNEL.key(),
                ])
                .exec()
                .await?;
            let row = transaction
                .find::<consent::Model>()
                .for_update()
                .filter(consent::Model::SUBJECT_KIND.eq(kind.to_owned()))
                .filter(consent::Model::SUBJECT_KEY.eq(subject_key.clone()))
                .filter(consent::Model::PURPOSE.eq(key.purpose.clone()))
                .filter(consent::Model::SCOPE.eq(key.scope.clone()))
                .filter(consent::Model::CHANNEL.eq(key.channel.clone()))
                .one()
                .await?
                .ok_or_else(|| Error::internal("a consent vanished"))?;
            let recorded = transaction
                .insert(consent_record::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    consent_id: row.id,
                    action: action.to_owned(),
                    evidence: evidence.to_string(),
                    source: source.to_owned(),
                    source_ref: source_ref.to_owned(),
                    recorded_at: at,
                })
                .on_conflict_do_nothing([
                    consent_record::Model::TENANT_ID.key(),
                    consent_record::Model::SOURCE_REF.key(),
                    consent_record::Model::ACTION.key(),
                ])
                .exec()
                .await?;
            if recorded == 0 {
                transaction.commit().await?;
                return Ok(describe_consent(&row));
            }
            // Chỉ ghi các cột đổi (như ActiveModel cũ): giá trị liên hệ khi có, trạng thái, mốc thời gian.
            let mut update = transaction.update::<consent::Model>();
            if value.is_some() {
                update = update.set(consent::Model::SUBJECT_VALUE, value.clone());
            }
            update = if action == "grant" {
                update
                    .set(consent::Model::STATE, "granted".to_owned())
                    .set(consent::Model::GRANTED_AT, Some(at))
            } else {
                update
                    .set(consent::Model::STATE, "withdrawn".to_owned())
                    .set(consent::Model::WITHDRAWN_AT, Some(at))
            };
            let saved = update
                .set(consent::Model::UPDATED_AT, at)
                .filter(consent::Model::ID.eq(row.id))
                .returning()
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| Error::internal("a consent vanished"))?;
            let payload = events::ConsentSnapshot {
                consent_id: saved.id,
                purpose: saved.purpose.clone(),
                scope: saved.scope.clone(),
                channel: saved.channel.clone(),
                was_granted: row.state == "granted",
            };
            let subject = Some(format!("compliance.consent:{}", saved.id));
            if action == "grant" {
                outbox
                    .record(&transaction, tenant, actor, subject, &events::ConsentGranted(payload))
                    .await?;
            } else {
                outbox
                    .record(
                        &transaction,
                        tenant,
                        actor,
                        subject,
                        &events::ConsentWithdrawn(payload),
                    )
                    .await?;
            }
            transaction.commit().await?;
            Ok(describe_consent(&saved))
        })
        .await
    }

    pub(crate) async fn grant_consent(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        subject: &ConsentSubject,
        key: &ConsentKey,
        evidence: &ConsentEvidence,
        source_ref: &str,
    ) -> Result<Consent, Error> {
        if evidence.text.trim().is_empty() || evidence.text_version.trim().is_empty() {
            return Err(Error::validation(vec![FieldError::new(
                "text",
                "required",
                "the text shown to the person and its version are required as proof",
            )]));
        }
        // Bằng chứng giữ mãi (cả sau khi xoá người): giới hạn độ dài, không thì một lời gọi ghi được cả MB.
        let mut problems = Vec::new();
        if evidence.text.chars().count() > EVIDENCE_TEXT_MAX {
            problems.push(
                FieldError::new("text", "length", "must be at most {max} characters")
                    .with_param("max", EVIDENCE_TEXT_MAX),
            );
        }
        if evidence.text_version.chars().count() > EVIDENCE_VERSION_MAX {
            problems.push(
                FieldError::new("text_version", "length", "must be at most {max} characters")
                    .with_param("max", EVIDENCE_VERSION_MAX),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let evidence_json = serde_json::to_value(evidence).map_err(Error::internal)?;
        let change = Change {
            action: "grant",
            evidence: evidence_json,
            source: &evidence.source,
            source_ref,
        };
        self.change_consent(tenant, actor, subject, key, change).await
    }

    pub(crate) async fn withdraw_consent(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        subject: &ConsentSubject,
        key: &ConsentKey,
        source: &str,
        source_ref: &str,
    ) -> Result<Consent, Error> {
        let change =
            Change { action: "withdraw", evidence: json!({"source": source}), source, source_ref };
        self.change_consent(tenant, actor, subject, key, change).await
    }

    async fn candidates(
        read: &TenantLatest<'_>,
        subject: &ConsentSubject,
        key: &ConsentKey,
    ) -> Result<Vec<consent::Model>, Error> {
        let (kind, subject_key, _, _) = subject_columns(subject);
        Self::covering(read, kind, vec![subject_key], key).await
    }

    /// Dòng của đối tượng loại `kind` có khoá trong `subject_keys`, ở khoá `key` hay khoá rộng hơn bao nó.
    async fn covering(
        read: &TenantLatest<'_>,
        kind: &str,
        subject_keys: Vec<String>,
        key: &ConsentKey,
    ) -> Result<Vec<consent::Model>, Error> {
        let scopes: Vec<String> = if key.scope.is_empty() {
            vec![String::new()]
        } else {
            vec![String::new(), key.scope.clone()]
        };
        let channels: Vec<String> = if key.channel.is_empty() {
            vec![String::new()]
        } else {
            vec![String::new(), key.channel.clone()]
        };
        read.find::<consent::Model>()
            .filter(consent::Model::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(consent::Model::SUBJECT_KEY.is_in(subject_keys))
            .filter(consent::Model::PURPOSE.eq(key.purpose.clone()))
            .filter(consent::Model::SCOPE.is_in(scopes))
            .filter(consent::Model::CHANNEL.is_in(channels))
            .all()
            .await
    }

    /// Như [`is_granted`](Self::is_granted) cho cả lô `subjects` (cùng thứ tự): mỗi loại đối tượng một query theo
    /// lô khoá, thay vì một query mỗi người (bản tin hỏi cho cả lô người nhận).
    pub(crate) async fn granted_many(
        &self,
        tenant: &TenantContext,
        subjects: &[ConsentSubject],
        key: &ConsentKey,
    ) -> Result<Vec<bool>, Error> {
        let read = tenant.db().read_latest();
        let columns: Vec<(&'static str, String)> = subjects
            .iter()
            .map(|subject| {
                let (kind, subject_key, _, _) = subject_columns(subject);
                (kind, subject_key)
            })
            .collect();
        let mut rows: HashMap<(&'static str, String), Vec<consent::Model>> = HashMap::new();
        for kind in ["user", "email", "phone"] {
            let keys: Vec<String> = columns
                .iter()
                .filter(|(of, _)| *of == kind)
                .map(|(_, subject_key)| subject_key.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            for chunk in keys.chunks(MANY_BATCH) {
                for row in Self::covering(&read, kind, chunk.to_vec(), key).await? {
                    rows.entry((kind, row.subject_key.clone())).or_default().push(row);
                }
            }
        }
        Ok(columns
            .iter()
            .map(|column| rows.get(column).is_some_and(|found| Self::granted(found)))
            .collect())
    }

    /// Đồng ý còn hiệu lực ở khoá đang hỏi: có một đồng ý (đúng khoá hay rộng hơn) không bị bản rút nào sau nó
    /// đè lên. `rows` chỉ gồm các dòng bao khoá đang hỏi (xem `candidates`), nên bản rút nào trong đó — rộng hơn,
    /// bằng hay hẹp hơn bản đồng ý — cũng áp cho khoá đang hỏi: bản mới nhất thắng. Đồng ý chung rồi rút riêng kênh
    /// email thì hỏi kênh email phải ra "không".
    fn granted(rows: &[consent::Model]) -> bool {
        let last_withdrawn = rows
            .iter()
            .filter(|row| row.state == "withdrawn")
            .filter_map(|row| row.withdrawn_at)
            .max();
        rows.iter()
            .filter(|row| row.state == "granted")
            .filter_map(|row| row.granted_at)
            .any(|granted_at| last_withdrawn.is_none_or(|withdrawn_at| granted_at > withdrawn_at))
    }

    /// Rút mọi đồng ý còn hiệu lực của `subject` (yêu cầu `request_id` của chủ thể). Chạy lại không ghi thêm:
    /// mỗi khoá một `source_ref` cố định, khoá đã rút thì bỏ qua.
    pub(crate) async fn withdraw_all(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        subject: &ConsentSubject,
        request_id: Uuid,
    ) -> Result<(), Error> {
        let (kind, subject_key, _, _) = subject_columns(subject);
        let granted = tenant
            .db()
            .read_latest()
            .find::<consent::Model>()
            .filter(consent::Model::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(consent::Model::SUBJECT_KEY.eq(subject_key))
            .filter(consent::Model::STATE.eq("granted".to_owned()))
            .all()
            .await?;
        for row in granted {
            let key = ConsentKey::new(row.purpose, row.scope, row.channel);
            let source_ref = format!("subject_request:{request_id}:{}", row.id);
            self.withdraw_consent(
                tenant,
                actor.clone(),
                subject,
                &key,
                "subject_request",
                &source_ref,
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn is_granted(
        &self,
        tenant: &TenantContext,
        subject: &ConsentSubject,
        key: &ConsentKey,
    ) -> Result<bool, Error> {
        // Đọc bản vừa commit, không bản đọc có thể trễ: rút đồng ý phải có hiệu lực ngay với mọi bên hỏi (bên lưu dữ
        // liệu kiểm lại sau khi ghi, gửi quảng cáo...) — trả lời "còn đồng ý" từ bản trễ là xử lý dữ liệu trái ý người.
        let rows = Self::candidates(&tenant.db().read_latest(), subject, key).await?;
        Ok(Self::granted(&rows))
    }

    pub(crate) async fn consent(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<Consent>, Error> {
        Ok(tenant
            .db()
            .read()
            .find::<consent::Model>()
            .filter(consent::Model::ID.eq(id))
            .one()
            .await?
            .map(|row| describe_consent(&row)))
    }

    /// Đồng ý của người gọi.
    pub(crate) async fn my_consents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Consent>, Error> {
        // Theo mục đích rồi id, keyset trong database (index `compliance_consents_subject_page_idx`).
        let rows = tenant
            .db()
            .read()
            .find::<consent::Model>()
            .filter(consent::Model::SUBJECT_KIND.eq("user".to_owned()))
            .filter(consent::Model::SUBJECT_KEY.eq(principal.user_id().to_string()))
            .page_by(consent::Model::PURPOSE, |row| row.purpose.clone(), consent::Model::ID, page)
            .await?;
        Ok(rows.map(|row| describe_consent(&row)))
    }
}
