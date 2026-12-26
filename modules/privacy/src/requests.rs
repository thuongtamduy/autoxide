//! Yêu cầu của chủ thể dữ liệu (Luật 91/2025/QH15 Điều 4 khoản 1, 5; Nghị định 356/2025/NĐ-CP Điều 5): nhận, hạn phản
//! hồi và hạn thực hiện theo bảng `rules/vn.json` (dữ liệu có ngày hiệu lực), một lần gia hạn, người xử lý, đóng.
//!
//! "Xem" / "cung cấp" dùng đúng đường xuất dữ liệu có sẵn (`PersonalDataExport`, như `GET /auth/me/export`); "xoá"
//! dùng đúng đường xoá tài khoản (`DELETE /auth/users/{id}`, `/auth/end-users/{id}`): khi tài khoản bị xoá, event `auth.user_deleted` đóng
//! các yêu cầu còn mở của người đó — module này không tự xoá dữ liệu. Yêu cầu xoá luôn đóng kèm bằng chứng
//! (`evidence`): ID event xoá tài khoản, hay — khi nhân sự đóng tay (xoá một phần dữ liệu ở module của nó) — người xác
//! nhận và kết quả kiểm bản xuất dữ liệu lúc đó (module nào còn giữ bao nhiêu mục).
//!
//! "Hạn chế" / "phản đối" có hiệu lực ngay khi nhận (Luật 91/2025/QH15 Điều 4 khoản 1; Điều 10: hạn chế xử lý): từ lúc
//! đó `has_consent` trả `false` và `is_restricted` trả `true` cho mục đích nêu trong yêu cầu (không nêu: mọi mục đích),
//! tới khi yêu cầu bị từ chối / huỷ, hay người đó đồng ý lại với mục đích ấy SAU yêu cầu (ý chí mới nhất thắng). Đóng
//! `completed` giữ hiệu lực tới khi nhân sự gỡ (`lifted`, `restrictions.rs`). Trạng thái suy ra từ chính bảng yêu cầu — không có bảng thứ hai phải giữ khớp.

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::consent::{GUARDIAN_RELATIONS, STAFF_CHANNELS};
use crate::entity::{Purpose, Request};
use crate::events::{self, RequestSnapshot};
use crate::intake::{Submitter, check_representative};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE, REQUESTS_READ};
use crate::purposes::purpose_not_found;
use crate::request_contact::Contact;
use crate::rules::{KINDS, RuleVersion, add_working_days};
use crate::service::{
    Due, PrivacyService, first_reminder, invalid, keep_due, next_reminder, one_of, past_moment,
    staff, text,
};

/// Kênh của yêu cầu chính chủ gửi khi đã đăng nhập.
const SELF_CHANNEL: &str = "self";
pub(crate) const RECEIVED: &str = "received";
pub(crate) const IN_PROGRESS: &str = "in_progress";
pub(crate) const COMPLETED: &str = "completed";
pub(crate) const REJECTED: &str = "rejected";
/// Yêu cầu còn mở khi tài khoản của chủ thể bị xoá (trừ yêu cầu xoá — đã được thực hiện).
pub(crate) const CANCELLED: &str = "cancelled";
/// Hạn chế / phản đối đã hoàn tất rồi được gỡ (`restrictions.rs`).
pub(crate) const LIFTED: &str = "lifted";
pub(crate) const STATUSES: [&str; 6] =
    [RECEIVED, IN_PROGRESS, COMPLETED, REJECTED, CANCELLED, LIFTED];

/// Loại yêu cầu chỉ được từ chối với một căn cứ luật nêu rõ (Luật 91/2025/QH15 Điều 10 khoản 1: rút đồng ý, hạn chế;
/// Điều 14 khoản 2: xoá; phản đối theo cùng ngoại lệ của Điều 19 — Nghị định 356/2025/NĐ-CP Điều 5 khoản 2).
pub(crate) const REFUSAL_NEEDS_BASIS: [&str; 4] =
    ["delete", "withdraw_consent", "restrict", "object"];

/// Loại yêu cầu mà bản xuất dữ liệu trả lời.
const EXPORT_KINDS: [&str; 2] = ["access", "provide"];

/// Một yêu cầu mới.
#[derive(Debug, Clone)]
pub(crate) struct NewRequest {
    pub kind: String,
    pub details: String,
    pub purpose_id: Option<Uuid>,
    /// Cha, mẹ hay người giám hộ gửi thay trẻ em; `None`: chính chủ thể.
    pub guardian: Option<crate::consent::Guardian>,
    /// Nơi báo kết quả cho người không tài khoản hay người gửi thay; bỏ qua (không lưu) với người dùng tự gửi.
    pub contact: Option<Contact>,
}

/// Yêu cầu nhân sự ghi thay (nhận qua thư, giấy, điện thoại…).
#[derive(Debug, Clone)]
pub(crate) struct ReceivedRequest {
    /// ID người dùng hay ID chủ thể không tài khoản (`POST /privacy/subjects/resolve`).
    pub user_id: Uuid,
    pub request: NewRequest,
    pub channel: String,
    /// Lúc nhận; `None`: bây giờ. Hạn tính từ lúc này.
    pub received_at: Option<Timestamp>,
}

/// Thay đổi một yêu cầu đang mở; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestChanges {
    pub assignee_id: Option<Uuid>,
    pub third_parties: Option<bool>,
    /// `true`: đã phản hồi chủ thể (trạng thái `in_progress`).
    pub responded: Option<bool>,
}

impl PrivacyService {
    /// Chính chủ gửi yêu cầu; nhận ngay bây giờ.
    pub(crate) async fn submit_own_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRequest,
    ) -> Result<Request, Error> {
        require_person(principal)?;
        let at = Timestamp::now();
        let actor = Actor::from(principal);
        let by =
            Submitter { actor, user_id: Some(principal.user_id()), open_cap: None, settle: true };
        self.insert_request(tenant, by, principal.user_id(), input, SELF_CHANNEL, at, Vec::new())
            .await
    }

    /// Nhân sự ghi một yêu cầu nhận qua kênh khác. Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn record_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ReceivedRequest,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems = Vec::new();
        one_of(&mut problems, "channel", &input.channel, &STAFF_CHANNELS);
        let received =
            past_moment(&mut problems, "received_at", input.received_at, Timestamp::now());
        let by = Submitter {
            actor: Actor::from(principal),
            user_id: Some(principal.user_id()),
            open_cap: None,
            settle: true,
        };
        // Tài khoản đã xoá: nội dung tự do ghi thêm cho ID ấy không event nào dọn nữa.
        self.require_someone(tenant, input.user_id).await?;
        self.insert_request(
            tenant,
            by,
            input.user_id,
            input.request,
            &input.channel,
            received,
            problems,
        )
        .await
    }

    /// Ghi một yêu cầu mới của chủ thể `user_id` (người dùng hay chủ thể không tài khoản) cùng event, trong một
    /// transaction. Chủ thể đã xoá: 404. Trẻ em theo ngày sinh đã ghi: xem [`check_representative`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn insert_request(
        &self,
        tenant: &TenantContext,
        by: Submitter,
        user_id: Uuid,
        input: NewRequest,
        channel: &str,
        received_at: Timestamp,
        mut problems: Vec<FieldError>,
    ) -> Result<Request, Error> {
        one_of(&mut problems, "kind", &input.kind, &KINDS);
        let details = text(&mut problems, "details", &input.details, 0, 5000);
        if let Some(guardian) = &input.guardian {
            one_of(&mut problems, "guardian.relation", &guardian.relation, &GUARDIAN_RELATIONS);
            text(&mut problems, "guardian.name", &guardian.name, 1, 200);
        }
        let contact = input.contact.as_ref().and_then(|contact| {
            autoxide_kernel::unstable::email::checked(
                &contact.email,
                "contact_email",
                &mut problems,
            )
            .map(|email| (email, contact.locale.clone()))
        });
        invalid(problems)?;
        // Địa chỉ trùng địa chỉ của chính chủ thể trong sổ (khớp mã băm) và không ai gửi thay: không cần xác nhận —
        // bên kiểm soát đã biết người đó theo địa chỉ này. Mọi địa chỉ khác chỉ nhận thư xác nhận tới khi được xác nhận.
        let own_address = match (&contact, &input.guardian) {
            (Some((email, _)), None) => {
                match crate::subjects::Identifier::parse(crate::subjects::EMAIL, email) {
                    Ok(identifier) => self
                        .find_subject(tenant, &identifier)
                        .await?
                        .is_some_and(|found| found.subject_id == user_id),
                    Err(_) => false,
                }
            }
            _ => false,
        };
        let rules = self.rules.at(received_at);
        let transaction = tenant.db().begin_write().await?;
        // Yêu cầu dừng xử lý xếp hàng với mọi lần đồng ý (`PrivacyService::append`), trước khi sinh ID của nó.
        let stops = crate::intake::STOP_KINDS.contains(&input.kind.as_str());
        if stops {
            transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
        }
        // Khoá dòng chủ thể: lệnh xoá chủ thể chạy cùng lúc chờ lần ghi này xong rồi đóng luôn yêu cầu mới. Có trần số
        // yêu cầu mở thì khoá ghi: các lần gửi cùng lúc cho một chủ thể xếp hàng, đếm rồi ghi không vượt trần.
        let subject = match by.open_cap {
            Some(_) => {
                transaction
                    .find::<crate::entity::Subject>()
                    .filter(crate::entity::Subject::SUBJECT_ID.eq(user_id))
                    .for_update()
                    .one()
                    .await?
            }
            None => crate::subjects::subject_for_share(&transaction, user_id).await?,
        };
        if subject.as_ref().is_some_and(|subject| subject.erased_at.is_some()) {
            return Err(crate::subjects::subject_not_found(user_id));
        }
        if let Some(cap) = by.open_cap {
            let open = transaction
                .find::<Request>()
                .filter(Request::USER_ID.eq(user_id))
                .filter(Request::CLOSED_AT.is_null())
                .filter(Request::CHANNEL.eq(channel.to_owned()))
                .count()
                .await?;
            if open >= cap {
                return Err(Error::too_many_requests(
                    "privacy.too_many_open_requests",
                    "You already have {max} open requests. Wait for an answer to them before making another.",
                )
                .with_param("max", cap));
            }
        }
        // Tuổi lúc NHẬN yêu cầu (nhân sự được ghi lùi ngày nhận): cha mẹ là người đại diện khi đó. Cờ người đại diện
        // của người thành niên thì theo hiện tại (không giữ lịch sử cờ): ghi lùi qua lúc đặt / gỡ cờ thì nêu theo cờ nay.
        let requires = crate::children::requires_for(&self.rules, subject.as_ref(), received_at);
        check_representative(requires, &input.kind, input.guardian.is_some(), user_id)?;
        // Mục đích nêu trong yêu cầu phải có thật.
        if let Some(purpose) = input.purpose_id {
            let found = transaction.find::<Purpose>().filter(Purpose::ID.eq(purpose)).one().await?;
            found.ok_or_else(|| purpose_not_found(purpose))?;
        }
        let has_guardian = input.guardian.is_some();
        let id = if stops {
            crate::restrictions::request_id(&transaction, user_id, input.purpose_id).await?
        } else {
            Uuid::now_v7()
        };
        let mut request = Request {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            kind: input.kind,
            status: RECEIVED.to_owned(),
            details,
            purpose_id: input.purpose_id,
            channel: channel.to_owned(),
            submitted_by: by.user_id,
            received_at,
            respond_by: received_at,
            due_at: received_at,
            third_parties: false,
            extension_days: 0,
            extension_reason: None,
            responded_at: None,
            assignee_id: None,
            resolution: None,
            closed_at: None,
            closed_by: None,
            remind_at: None,
            rule_version: rules.effective_from.clone(),
            updated_at: Timestamp::now(),
            evidence: None,
            lifted_at: None,
            lifted_by: None,
            lift_reason: None,
            subject_deleted_at: None,
            guardian_relation: input.guardian.as_ref().map(|guardian| guardian.relation.clone()),
            guardian_name: input.guardian.map(|guardian| guardian.name.trim().to_owned()),
            refusal_basis: None,
            contact_email: None,
            contact_locale: None,
            contact_confirm_by: None,
            contact_confirmed_at: None,
            contact_confirmed_by: None,
            contact_confirm_reason: None,
            contact_counted_at: None,
        };
        // Địa chỉ chỉ giữ khi có ai cần nó: người gửi thay, hay chủ thể không có tài khoản (người dùng được báo qua tài
        // khoản). Thu thập ít nhất có thể.
        let needs_contact = has_guardian
            || subject.as_ref().is_some_and(|subject| subject.kind != crate::subjects::USER);
        if let (Some((email, locale)), true) = (contact, needs_contact) {
            request.contact_email = Some(email);
            request.contact_locale = locale;
            if !own_address {
                request.contact_confirm_by =
                    Some(crate::request_contact::confirm_by(Timestamp::now())?);
            }
        }
        plan(&mut request, rules, Timestamp::now())?;
        request.remind_at = first_reminder(&pending(&request, rules), Timestamp::now());
        transaction.insert(request.clone()).exec().await?;
        let event = events::RequestSubmitted(Change::created(RequestSnapshot::from(&request)));
        let subject = events::request_subject(request.id);
        let actor = by.actor;
        self.outbox.record(&transaction, tenant, actor, subject.clone(), &event).await?;
        // Hạn chế / phản đối có hiệu lực ngay: báo module đang xử lý định kỳ dừng lại.
        crate::restrictions::record_restricted(&self.outbox, &transaction, tenant, actor, &request)
            .await?;
        if by.settle {
            self.settle_later(&transaction, tenant, user_id).await?;
        }
        if request.contact_confirm_by.is_some() {
            crate::request_contact::record_contact_added(
                self,
                &transaction,
                tenant,
                actor,
                &request,
            )
            .await?;
        }
        transaction.commit().await?;
        tracing::info!(request_id = %request.id, kind = %request.kind, "data subject request received");
        Ok(request)
    }

    /// Yêu cầu `id`: của chính người gọi, hay mọi yêu cầu với `privacy.requests.read` ở nút gốc. Không được xem thì
    /// báo như không có.
    pub(crate) async fn get_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Request, Error> {
        let request = tenant
            .db()
            .read()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if request.user_id != principal.user_id() && staff(principal, &REQUESTS_READ).is_err() {
            return Err(request_not_found(id));
        }
        Ok(request)
    }

    /// Giao người xử lý, đánh dấu cần bên thứ ba (hạn dài hơn), hay ghi đã phản hồi chủ thể. Cần
    /// `privacy.requests.manage` ở nút gốc; yêu cầu đã đóng thì `privacy.request_closed`.
    pub(crate) async fn update_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: RequestChanges,
        expected: Option<Timestamp>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        if changes.responded == Some(false) {
            return Err(Error::validation(vec![FieldError::new(
                "responded",
                "one_of",
                "can only be `true`: an answer sent cannot be taken back",
            )]));
        }
        let transaction = tenant.db().begin_write().await?;
        let before = open_request(&transaction, id).await?;
        autoxide_kernel::version::require(before.updated_at, expected)?;
        let mut after = before.clone();
        let at = Timestamp::now();
        if let Some(assignee) = changes.assignee_id {
            after.assignee_id = Some(assignee);
        }
        if let Some(third_parties) = changes.third_parties {
            // Bật bên thứ ba kéo dài hạn: không được làm khi đã quá hạn (sẽ xoá dấu quá hạn lùi về trước).
            if third_parties && !before.third_parties && before.due_at <= at {
                return Err(overdue(id));
            }
            after.third_parties = third_parties;
        }
        if changes.responded == Some(true) && after.responded_at.is_none() {
            after.responded_at = Some(at);
            after.status = IN_PROGRESS.to_owned();
        }
        let rules = self.rules.at(after.received_at);
        plan(&mut after, rules, at)?;
        after.updated_at = at;
        self.save_request(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Gia hạn một lần, tối đa số ngày luật cho với loại yêu cầu này, kèm lý do báo chủ thể. Cần
    /// `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn extend_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        days: i32,
        reason: String,
        expected: Option<Timestamp>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems = Vec::new();
        let reason = text(&mut problems, "reason", &reason, 1, 1000);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = open_request(&transaction, id).await?;
        autoxide_kernel::version::require(before.updated_at, expected)?;
        let rules = self.rules.at(before.received_at);
        let max = rule_of(rules, &before.kind)?.max_extension_days;
        if !(1..=max).contains(&i64::from(days)) {
            return Err(Error::validation(vec![
                FieldError::new(
                    "days",
                    "range",
                    "must be 1 to {max} days for this kind of request",
                )
                .with_param("max", max),
            ]));
        }
        if before.extension_days > 0 {
            return Err(Error::conflict(
                "privacy.request_already_extended",
                "Request `{id}` was already extended once; the law allows one extension.",
            )
            .with_param("id", id));
        }
        let at = Timestamp::now();
        // Gia hạn phải báo trước khi hết hạn; gia hạn sau hạn sẽ xoá dấu quá hạn lùi về trước.
        if before.due_at <= at {
            return Err(overdue(id));
        }
        let mut after = before.clone();
        after.extension_days = days;
        after.extension_reason = Some(reason);
        plan(&mut after, rules, at)?;
        after.updated_at = at;
        self.save_request(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Bản xuất dữ liệu cá nhân của chủ thể một yêu cầu "xem" / "cung cấp", để gửi cho họ — đúng bản
    /// `GET /auth/me/export` trả cho chính chủ. Ghi event (ai đã lấy dữ liệu của ai). Cần `privacy.requests.export`
    /// ở nút gốc; yêu cầu phải còn mở và đúng loại.
    pub(crate) async fn export_request_data(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        staff(principal, &REQUESTS_EXPORT)?;
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if !EXPORT_KINDS.contains(&request.kind.as_str()) {
            return Err(Error::conflict(
                "privacy.request_kind_mismatch",
                "Request `{id}` is not a request to see or receive data; only those are answered with an export.",
            )
            .with_param("id", id));
        }
        if request.closed_at.is_some() {
            return Err(request_closed(id));
        }
        if self.without_account(tenant, &request).await? {
            return Err(crate::subject_data::subject_without_account(request.user_id));
        }
        // Xuất NGOÀI transaction ghi (đọc mọi module, có thể lâu); event ghi sau trong một transaction ngắn.
        let data = self.export.export(tenant, request.user_id).await?;
        let transaction = tenant.db().begin_write().await?;
        let snapshot = RequestSnapshot::from(&request);
        let event = events::RequestDataExported(Change::updated(snapshot.clone(), snapshot));
        let subject = events::request_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(request_id = %id, "personal data exported for a data subject request");
        Ok(data)
    }

    pub(crate) async fn save_request(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Request,
        after: &Request,
    ) -> Result<(), Error> {
        transaction
            .update::<Request>()
            .set(Request::STATUS, after.status.clone())
            .set(Request::ASSIGNEE_ID, after.assignee_id)
            .set(Request::THIRD_PARTIES, after.third_parties)
            .set(Request::EXTENSION_DAYS, after.extension_days)
            .set(Request::EXTENSION_REASON, after.extension_reason.clone())
            .set(Request::RESPONDED_AT, after.responded_at)
            .set(Request::RESOLUTION, after.resolution.clone())
            .set(Request::CLOSED_AT, after.closed_at)
            .set(Request::CLOSED_BY, after.closed_by)
            .set(Request::DUE_AT, after.due_at)
            .set(Request::REMIND_AT, after.remind_at)
            .set(Request::UPDATED_AT, after.updated_at)
            .set(Request::EVIDENCE, after.evidence.clone())
            .set(Request::LIFTED_AT, after.lifted_at)
            .set(Request::LIFTED_BY, after.lifted_by)
            .set(Request::LIFT_REASON, after.lift_reason.clone())
            .set(Request::REFUSAL_BASIS, after.refusal_basis.clone())
            .filter(Request::ID.eq(after.id))
            .exec()
            .await?;
        let change = Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(after));
        let event = events::RequestUpdated(change);
        let subject = events::request_subject(after.id);
        let actor = Actor::from(principal);
        self.outbox.record(transaction, tenant, actor, subject.clone(), &event).await?;
        if let Some(assignee_id) =
            after.assignee_id.filter(|_| after.assignee_id != before.assignee_id)
        {
            let event = events::RequestAssigned(events::Assignment {
                request_id: after.id,
                kind: after.kind.clone(),
                assignee_id,
                previous_assignee_id: before.assignee_id,
                respond_by: after.respond_by,
                responded_at: after.responded_at,
                due_at: after.due_at,
            });
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        // Chủ thể phải được báo khi yêu cầu bị gia hạn (kèm lý do) hay đóng (làm xong / từ chối kèm lý do): Luật
        // 91/2025/QH15 Điều 13 khoản 3, Điều 14 khoản 5; Nghị định 356/2025/NĐ-CP Điều 5. Module gửi tin nghe event này.
        let outcome = if before.extension_days == 0 && after.extension_days > 0 {
            Some("extended")
        } else if before.status != after.status
            && (after.status == COMPLETED || after.status == REJECTED)
        {
            Some(after.status.as_str())
        } else {
            None
        };
        let Some(outcome) = outcome else { return Ok(()) };
        self.record_outcome(transaction, tenant, actor, after, outcome).await
    }

    /// Ghi event `privacy.request_outcome` (`outcome`: `extended`, `completed`, `rejected`) cho `request`, trong
    /// `transaction`. Bên gửi tin chống trùng theo yêu cầu + kết quả + người nhận, nên ghi lại (khi địa chỉ vừa được xác
    /// nhận) chỉ tới người chưa nhận.
    pub(crate) async fn record_outcome(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        after: &Request,
        outcome: &str,
    ) -> Result<(), Error> {
        let subject = events::request_subject(after.id);
        // Người không có tài khoản có dòng chủ thể loại khác `user`; người dùng có thể không có dòng nào.
        let kind = transaction
            .find::<crate::entity::Subject>()
            .filter(crate::entity::Subject::SUBJECT_ID.eq(after.user_id))
            .one()
            .await?
            .map(|subject| subject.kind);
        let is_user = kind.as_deref().is_none_or(|kind| kind == crate::subjects::USER);
        let event = events::RequestOutcome(events::OutcomeSnapshot {
            request_id: after.id,
            subject_id: after.user_id,
            user_id: is_user.then_some(after.user_id),
            kind: after.kind.clone(),
            outcome: outcome.to_owned(),
            due_at: after.due_at,
            closed_at: after.closed_at,
            guardian_relation: after.guardian_relation.clone(),
        });
        self.outbox.record(transaction, tenant, actor, subject, &event).await
    }

    /// Tài khoản `user_id` đã bị xoá: xem [`crate::forget::forget_user`].
    pub(crate) async fn forget_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        event_id: Uuid,
    ) -> Result<(), Error> {
        let (outbox, jobs) = (Some(&self.outbox), Some(&self.jobs));
        crate::forget::forget_user(outbox, jobs, tenant, user_id, event_id).await
    }
}

/// Đặt hạn phản hồi, hạn thực hiện (theo loại, bên thứ ba, gia hạn) và lần nhắc kế tiếp của `request`.
pub(crate) fn plan(
    request: &mut Request,
    rules: &RuleVersion,
    now: Timestamp,
) -> Result<(), Error> {
    let rule = rule_of(rules, &request.kind)?;
    let due_before = request.due_at;
    request.respond_by = add_working_days(request.received_at, rule.respond_working_days);
    let days = if request.third_parties { rule.third_party_days } else { rule.complete_days };
    request.due_at =
        request.received_at + Duration::from_days(days + i64::from(request.extension_days));
    request.remind_at = if request.closed_at.is_some() {
        None
    } else {
        let deadlines = pending(request, rules);
        // Hạn bị rút ngắn (thôi có bên thứ ba) có thể đã tới mốc nhắc hay đã qua: nhắc ngay, như việc ghi trễ.
        let next = if request.due_at < due_before {
            first_reminder(&deadlines, now)
        } else {
            next_reminder(&deadlines, now)
        };
        keep_due(request.remind_at, next, now)
    };
    Ok(())
}

/// Hạn chưa xong của một yêu cầu còn mở: phản hồi (khi chưa phản hồi) và thực hiện.
pub(crate) fn pending(request: &Request, rules: &RuleVersion) -> Vec<Due> {
    if request.closed_at.is_some() {
        return Vec::new();
    }
    let lead = Duration::from_hours(rules.reminders.request_hours_before);
    let due = |at| Due::new(request.received_at, at, lead);
    let mut deadlines = vec![due(request.due_at)];
    if request.responded_at.is_none() {
        deadlines.push(due(request.respond_by));
    }
    deadlines
}

fn rule_of<'a>(rules: &'a RuleVersion, kind: &str) -> Result<&'a crate::rules::RequestRule, Error> {
    rules
        .requests
        .get(kind)
        .ok_or_else(|| Error::internal(format!("privacy rules have no deadlines for `{kind}`")))
}

/// Yêu cầu còn mở, khoá dòng tới hết transaction (hai lệnh cùng lúc không gia hạn hai lần).
pub(crate) async fn open_request(transaction: &TenantTx, id: Uuid) -> Result<Request, Error> {
    let request = transaction
        .find::<Request>()
        .filter(Request::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| request_not_found(id))?;
    if request.closed_at.is_some() {
        return Err(request_closed(id));
    }
    // Chủ thể đã xoá tài khoản: hệ thống tự đóng, nhân sự không ghi thêm nội dung nào sau khi nội dung của họ đã xoá.
    if request.subject_deleted_at.is_some() {
        return Err(Error::conflict(
            "privacy.request_closing_itself",
            "The account of the subject of request `{id}` was deleted. The request closes by itself once every module has \
             deleted what it kept about them.",
        )
        .with_param("id", id));
    }
    Ok(request)
}

fn overdue(id: Uuid) -> Error {
    Error::conflict(
        "privacy.request_overdue",
        "Request `{id}` is past its deadline; its deadline can no longer be moved later.",
    )
    .with_param("id", id)
}

/// Bên gọi việc tự phục vụ (gửi yêu cầu về dữ liệu của chính mình, đồng ý / rút đồng ý) phải là một người: tài khoản
/// dịch vụ (`ActorKind::Service`, chỉ key của tài khoản dịch vụ mang loại này) không có dữ liệu cá nhân để hỏi hay đồng
/// ý. Nhân sự ghi thay một người thì dùng đường của nhân sự, có permission riêng.
pub(crate) fn require_person(principal: &Principal) -> Result<(), Error> {
    if principal.actor_kind() == autoxide_kernel::access::ActorKind::Service {
        return Err(Error::forbidden(
            "privacy.not_a_person",
            "A service account has no personal data of its own, so it cannot make a data request or give consent for \
             itself. Staff record a person's request or consent with the staff endpoints instead.",
        ));
    }
    Ok(())
}

pub(crate) fn request_not_found(id: Uuid) -> Error {
    Error::not_found("privacy.request_not_found", "There is no request `{id}`.")
        .with_param("id", id)
}

fn request_closed(id: Uuid) -> Error {
    Error::conflict("privacy.request_closed", "Request `{id}` is closed and cannot change.")
        .with_param("id", id)
}

/// Yêu cầu của một người, cho bản xuất dữ liệu cá nhân. `subject_ids`: ID người dùng, hay ID (các) dòng chủ thể của cùng
/// một người không có tài khoản.
pub(crate) async fn export(
    tenant: &TenantContext,
    subject_ids: &[Uuid],
) -> Result<Vec<Value>, Error> {
    let requests = tenant
        .db()
        .read_latest()
        .find::<Request>()
        .filter(Request::USER_ID.is_in(subject_ids.iter().copied()))
        .order_asc(Request::ID)
        .all()
        .await?;
    Ok(requests.iter().map(exported).collect())
}

/// Bằng chứng đã xoá của yêu cầu, cho chính chủ thể đọc: bỏ ID nhân sự (`by`) đã xác nhận hay đã xoá.
pub(crate) fn own_evidence(request: &Request) -> Option<Value> {
    let text = request.evidence.as_deref()?;
    // Chuỗi JSON do module tự ghi; hỏng (không xảy ra) thì coi như không có.
    let mut evidence: Value = serde_json::from_str(text).ok()?;
    for part in evidence.as_object_mut()?.values_mut().filter_map(Value::as_object_mut) {
        part.remove("by");
    }
    Some(evidence)
}

/// Một yêu cầu trong bản xuất. Phần nói về người khác không đưa ra, nêu tên ở `left_out`: địa chỉ nhận tin khi người khác
/// gửi thay hay khi chưa ai xác nhận nó là của người để lại (có thể là địa chỉ của người lạ gõ nhầm); lý do nhân sự xác
/// nhận thay địa chỉ (có thể tả giấy tờ của người giám hộ — `RequestResponse::for_subject` cũng bỏ).
fn exported(request: &Request) -> Value {
    let own_contact = request.guardian_relation.is_none() && request.contact_confirm_by.is_none();
    let contact_email = request.contact_email.as_deref().filter(|_| own_contact);
    let mut left_out = Vec::new();
    if request.contact_email.is_some() && contact_email.is_none() {
        left_out.push("contact_email");
    }
    if request.contact_confirm_reason.is_some() {
        left_out.push("contact_confirm_reason");
    }
    json!({
        "id": request.id,
        "kind": request.kind,
        "status": request.status,
        "details": request.details,
        "purpose_id": request.purpose_id,
        "channel": request.channel,
        "guardian_relation": request.guardian_relation,
        "guardian_name": request.guardian_name,
        "contact_email": contact_email,
        "received_at": request.received_at,
        "respond_by": request.respond_by,
        "responded_at": request.responded_at,
        "due_at": request.due_at,
        "extension_days": request.extension_days,
        "extension_reason": request.extension_reason,
        "resolution": request.resolution,
        "refusal_basis": request.refusal_basis,
        "closed_at": request.closed_at,
        "evidence": own_evidence(request),
        "lifted_at": request.lifted_at,
        "lift_reason": request.lift_reason,
        "left_out": left_out,
    })
}

/// Tài khoản dịch vụ (bên gọi mang `ActorKind::Service`) không dùng được việc tự phục vụ: gửi yêu cầu về dữ liệu, đồng ý /
/// rút đồng ý. Người thật gọi bằng key của mình vẫn được.
#[cfg(test)]
mod service_account_tests {
    use autoxide_kernel::access::{ActorKind, Principal};
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::json;
    use uuid::Uuid;

    use crate::tests::{ALL, purpose, rest};

    #[tokio::test]
    async fn tai_khoan_dich_vu_khong_tu_phuc_vu() {
        TestDatabase::run(async |test| {
            let robot = Principal::new(Uuid::from_u128(0x5e1), [])
                .via_api_key(Uuid::from_u128(0x5e2))
                .with_actor_kind(ActorKind::Service);
            let person = Principal::new(Uuid::from_u128(0xada), [])
                .via_api_key(Uuid::from_u128(0xada2))
                .with_actor_kind(ActorKind::Human);
            let app = TestApp::builder(test)
                .user("dpo", 0xd90, &ALL)
                .principal("robot", robot)
                .principal("person", person)
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let id = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
            let request = json!({"kind": "access", "details": "Send my data."});
            let consent = json!({"granted": true, "notice_version": 1});
            let consent_path = format!("/me/consents/{id}");
            for (method, path, body) in
                [("POST", "/me/requests", &request), ("PUT", consent_path.as_str(), &consent)]
            {
                let (status, problem) = rest(&app, method, path, "robot", Some(body.clone())).await;
                assert_eq!(
                    (status, problem["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some("privacy.not_a_person")),
                    "{path}"
                );
                let (status, answer) = rest(&app, method, path, "person", Some(body.clone())).await;
                assert!(status.is_success(), "{path}: {answer}");
            }
        })
        .await
        .unwrap();
    }
}
