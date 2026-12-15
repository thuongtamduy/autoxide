//! Yêu cầu của chủ thể dữ liệu (Luật 91/2025/QH15 Điều 4 khoản 1, 5; Nghị định 356/2025/NĐ-CP Điều 5): nhận, hạn phản
//! hồi và hạn thực hiện theo bảng `rules/vn.json` (dữ liệu có ngày hiệu lực), một lần gia hạn, người xử lý, đóng.
//!
//! "Xem" / "cung cấp" dùng đúng đường xuất dữ liệu có sẵn (`PersonalDataExport`, như `GET /auth/me/export`); "xoá"
//! dùng đúng đường xoá tài khoản (`DELETE /auth/users/{id}`): khi tài khoản bị xoá, event `auth.user_deleted` đóng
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
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::consent::{ConsentInput, Party, REQUEST_CHANNEL, STAFF_CHANNELS};
use crate::entity::{ConsentState, Purpose, Request};
use crate::events::{self, RequestSnapshot};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE, REQUESTS_READ};
use crate::purposes::purpose_not_found;
use crate::rules::{KINDS, RuleVersion, add_working_days};
use crate::service::{
    PrivacyService, first_reminder, invalid, keep_due, next_reminder, now, one_of, past_moment,
    staff, text,
};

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

/// Loại yêu cầu mà bản xuất dữ liệu trả lời.
const EXPORT_KINDS: [&str; 2] = ["access", "provide"];
/// Câu kết quả của mọi yêu cầu của người đã xoá tài khoản (thay kết quả tự do bị xoá), cho người đọc; logic dựa vào cột
/// `subject_deleted_at`.
const ACCOUNT_DELETED: &str = "The account and its data were deleted.";

/// Một yêu cầu mới.
#[derive(Debug, Clone)]
pub(crate) struct NewRequest {
    pub kind: String,
    pub details: String,
    pub purpose_id: Option<Uuid>,
}

/// Yêu cầu nhân sự ghi thay (nhận qua thư, giấy, điện thoại…).
#[derive(Debug, Clone)]
pub(crate) struct ReceivedRequest {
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

/// Bộ lọc danh sách của nhân sự.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestFilter {
    pub status: Option<String>,
    pub user_id: Option<Uuid>,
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
        let at = now();
        self.insert_request(tenant, principal, principal.user_id(), input, "self", at, Vec::new())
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
        let received = past_moment(&mut problems, "received_at", input.received_at, now());
        self.insert_request(
            tenant,
            principal,
            input.user_id,
            input.request,
            &input.channel,
            received,
            problems,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        input: NewRequest,
        channel: &str,
        received_at: Timestamp,
        mut problems: Vec<FieldError>,
    ) -> Result<Request, Error> {
        one_of(&mut problems, "kind", &input.kind, &KINDS);
        let details = text(&mut problems, "details", &input.details, 0, 5000);
        invalid(problems)?;
        let rules = self.rules.at(received_at);
        let transaction = tenant.db().begin_write().await?;
        // Mục đích nêu trong yêu cầu phải có thật.
        if let Some(purpose) = input.purpose_id {
            let found = transaction.find::<Purpose>().filter(Purpose::ID.eq(purpose)).one().await?;
            found.ok_or_else(|| purpose_not_found(purpose))?;
        }
        let mut request = Request {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            kind: input.kind,
            status: RECEIVED.to_owned(),
            details,
            purpose_id: input.purpose_id,
            channel: channel.to_owned(),
            submitted_by: Some(principal.user_id()),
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
            updated_at: now(),
            evidence: None,
            lifted_at: None,
            lifted_by: None,
            lift_reason: None,
            subject_deleted_at: None,
        };
        plan(&mut request, rules, now())?;
        let lead = Duration::from_hours(rules.reminders.request_hours_before);
        request.remind_at = first_reminder(&pending(&request), lead, now());
        transaction.insert(request.clone()).exec().await?;
        let event = events::RequestSubmitted(Change::created(RequestSnapshot::from(&request)));
        let subject = events::request_subject(request.id);
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, subject.clone(), &event).await?;
        // Hạn chế / phản đối có hiệu lực ngay: báo module đang xử lý định kỳ dừng lại.
        crate::restrictions::record_restricted(&self.outbox, &transaction, tenant, actor, &request)
            .await?;
        transaction.commit().await?;
        tracing::info!(request_id = %request.id, kind = %request.kind, "data subject request received");
        Ok(request)
    }

    /// Một trang yêu cầu của mọi người, mới trước theo mặc định. Cần `privacy.requests.read` ở nút gốc.
    pub(crate) async fn list_requests(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: RequestFilter,
        page: &PageRequest,
    ) -> Result<Page<Request>, Error> {
        staff(principal, &REQUESTS_READ)?;
        let mut problems = Vec::new();
        if let Some(status) = &filter.status {
            one_of(&mut problems, "status", status, &STATUSES);
        }
        invalid(problems)?;
        let read = tenant.db().read();
        let mut find = read.find::<Request>();
        if let Some(user) = filter.user_id {
            find = find.filter(Request::USER_ID.eq(user));
        }
        if let Some(status) = filter.status {
            find = find.filter(Request::STATUS.eq(status));
        }
        find.page(Request::ID, page).await
    }

    /// Một trang yêu cầu của chính người gọi.
    pub(crate) async fn list_own_requests(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Request>, Error> {
        tenant
            .db()
            .read()
            .find::<Request>()
            .filter(Request::USER_ID.eq(principal.user_id()))
            .page(Request::ID, page)
            .await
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
        let mut after = before.clone();
        let at = now();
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
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems = Vec::new();
        let reason = text(&mut problems, "reason", &reason, 1, 1000);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = open_request(&transaction, id).await?;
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
        let at = now();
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

    /// Đóng yêu cầu: `completed` (đã làm) hay `rejected` (không làm, kèm lý do theo luật). Đóng một yêu cầu rút đồng
    /// ý có mục đích thì ghi luôn việc rút đồng ý vào sổ, cùng transaction. Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn close_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        outcome: String,
        resolution: String,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems = Vec::new();
        one_of(&mut problems, "outcome", &outcome, &[COMPLETED, REJECTED]);
        let resolution = text(&mut problems, "resolution", &resolution, 1, 5000);
        invalid(problems)?;
        // Yêu cầu xoá đóng tay là `completed`: kiểm bản xuất dữ liệu của chủ thể NGOÀI transaction ghi (đọc mọi module,
        // có thể lâu) và ghi kết quả làm bằng chứng.
        let evidence = if outcome == COMPLETED {
            self.deletion_evidence(tenant, principal, id).await?
        } else {
            None
        };
        let transaction = tenant.db().begin_write().await?;
        let before = open_request(&transaction, id).await?;
        let at = now();
        let mut after = before.clone();
        if after.kind == "delete" && outcome == COMPLETED {
            // Loại đã kiểm ở trên (đọc trước khi khoá; loại không bao giờ đổi): bằng chứng luôn có ở đây.
            after.evidence = evidence;
        }
        after.status = outcome;
        after.resolution = Some(resolution);
        after.closed_at = Some(at);
        after.closed_by = Some(principal.user_id());
        after.responded_at = after.responded_at.or(Some(at));
        after.remind_at = None;
        after.updated_at = at;
        if after.status == COMPLETED
            && after.kind == "withdraw_consent"
            && let Some(purpose_id) = after.purpose_id
        {
            let input = ConsentInput {
                purpose_id,
                granted: false,
                notice_version: 0,
                channel: REQUEST_CHANNEL.to_owned(),
                evidence: Some(format!("privacy.request:{id}")),
                party: Party::Subject,
            };
            self.append_consent(&transaction, tenant, principal, before.user_id, input).await?;
        }
        self.save_request(&transaction, tenant, principal, &before, &after).await?;
        // Từ chối yêu cầu hạn chế / phản đối: gỡ hạn chế, báo module khác xử lý lại.
        let actor = Actor::from(principal);
        crate::restrictions::record_resumed(
            &self.outbox,
            &transaction,
            tenant,
            actor,
            &before,
            &after.status,
        )
        .await?;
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

    /// Bằng chứng khi nhân sự đóng `completed` một yêu cầu xoá: ai xác nhận, lúc nào, và phần dữ liệu còn lại trong bản
    /// xuất của chủ thể (module → số mục; bỏ phần của chính `privacy`: sổ đồng ý và yêu cầu là bằng chứng phải giữ).
    /// Không chặn khi còn dữ liệu: người đó có thể chỉ xin xoá một phần (Luật 91/2025 Điều 4 khoản 1), nên phần còn lại
    /// được ghi rõ để bên kiểm soát chứng minh được đã làm gì. `None` với yêu cầu loại khác.
    async fn deletion_evidence(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<String>, Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if request.kind != "delete" || request.closed_at.is_some() {
            return Ok(None);
        }
        let data = self.export.export(tenant, request.user_id).await?;
        let remaining: BTreeMap<&str, usize> = data
            .iter()
            .filter(|(module, _)| **module != "privacy")
            .map(|(module, part)| (*module, entries(part)))
            .filter(|(_, count)| *count > 0)
            .collect();
        let evidence = json!({"confirmed": {
            "by": principal.user_id(),
            "checked_at": now(),
            "remaining": remaining,
        }});
        Ok(Some(evidence.to_string()))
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
            .filter(Request::ID.eq(after.id))
            .exec()
            .await?;
        let change = Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(after));
        let event = events::RequestUpdated(change);
        let subject = events::request_subject(after.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }

    /// Tài khoản `user_id` đã bị xoá (event `event_id`): xem [`forget_user`].
    pub(crate) async fn forget_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        event_id: Uuid,
    ) -> Result<(), Error> {
        forget_user(Some(&self.outbox), tenant, user_id, event_id).await
    }
}

/// Số mục trong phần dữ liệu của một module: phần tử của danh sách, trường có giá trị của đối tượng (đếm sâu); `null`
/// không tính.
fn entries(part: &Value) -> usize {
    match part {
        Value::Null => 0,
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.values().map(entries).sum(),
        _ => 1,
    }
}

/// Tài khoản `user_id` đã bị xoá: đóng yêu cầu còn mở của họ (yêu cầu xoá `completed`, còn lại `cancelled`), xoá nội
/// dung tự do của mọi yêu cầu của họ, bỏ trạng thái đồng ý hiện tại. `outbox`: `None` khi module đang tắt (chế độ
/// "nghỉ" — không có outbox để ghi event, dữ liệu vẫn được xử lý như khi bật).
pub(crate) async fn forget_user(
    outbox: Option<&autoxide_kernel::event::Outbox>,
    tenant: &TenantContext,
    user_id: Uuid,
    event_id: Uuid,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let open = transaction
        .find::<Request>()
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::CLOSED_AT.is_null())
        .for_update()
        .all()
        .await?;
    let at = now();
    // Nội dung tự do có thể mang dữ liệu cá nhân: xoá ở MỌI yêu cầu của người đó (chi tiết, lý do gia hạn, kết quả, lý
    // do gỡ hạn chế); kết quả thay bằng câu cố định [`ACCOUNT_DELETED`] cho người đọc; `subject_deleted_at` ghi lúc
    // chủ thể không còn (giữ lần đầu khi event tới lại). Dòng yêu cầu (loại, mốc thời gian) giữ làm bằng chứng đã xử lý
    // đúng hạn.
    transaction
        .update::<Request>()
        .set(Request::DETAILS, String::new())
        .set(Request::EXTENSION_REASON, None::<String>)
        .set(Request::RESOLUTION, Some(ACCOUNT_DELETED.to_owned()))
        .set(Request::LIFT_REASON, None::<String>)
        .filter(Request::USER_ID.eq(user_id))
        .exec()
        .await?;
    transaction
        .update::<Request>()
        .set(Request::SUBJECT_DELETED_AT, Some(at))
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::SUBJECT_DELETED_AT.is_null())
        .exec()
        .await?;
    for before in &open {
        let mut after = before.clone();
        // Yêu cầu xoá: đã thực hiện qua đúng đường xoá tài khoản. Yêu cầu khác: không còn đối tượng — huỷ, không
        // ghi là đã làm.
        after.status = if before.kind == "delete" { COMPLETED } else { CANCELLED }.to_owned();
        after.resolution = Some(ACCOUNT_DELETED.to_owned());
        if before.kind == "delete" {
            // Bằng chứng: event xoá tài khoản (audit log giữ nó) đã đóng yêu cầu.
            after.evidence = Some(json!({"account_deleted": {"event_id": event_id}}).to_string());
        }
        after.closed_at = Some(at);
        after.responded_at = after.responded_at.or(Some(at));
        after.remind_at = None;
        after.updated_at = at;
        transaction
            .update::<Request>()
            .set(Request::STATUS, after.status.clone())
            .set(Request::RESOLUTION, after.resolution.clone())
            .set(Request::CLOSED_AT, after.closed_at)
            .set(Request::RESPONDED_AT, after.responded_at)
            .set(Request::REMIND_AT, None::<Timestamp>)
            .set(Request::UPDATED_AT, at)
            .set(Request::EVIDENCE, after.evidence.clone())
            .filter(Request::ID.eq(before.id))
            .exec()
            .await?;
        let change = Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(&after));
        if let Some(outbox) = outbox {
            let event = events::RequestUpdated(change);
            let subject = events::request_subject(before.id);
            outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            let status = after.status.as_str();
            crate::restrictions::record_resumed(
                outbox,
                &transaction,
                tenant,
                Actor::system(),
                before,
                status,
            )
            .await?;
        }
    }
    transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(user_id)).exec().await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, closed = open.len(), "privacy data of a deleted user handled");
    Ok(())
}

/// Đặt hạn phản hồi, hạn thực hiện (theo loại, bên thứ ba, gia hạn) và lần nhắc kế tiếp của `request`.
pub(crate) fn plan(
    request: &mut Request,
    rules: &RuleVersion,
    now: Timestamp,
) -> Result<(), Error> {
    let rule = rule_of(rules, &request.kind)?;
    request.respond_by = add_working_days(request.received_at, rule.respond_working_days);
    let days = if request.third_parties { rule.third_party_days } else { rule.complete_days };
    request.due_at =
        request.received_at + Duration::from_days(days + i64::from(request.extension_days));
    request.remind_at = if request.closed_at.is_some() {
        None
    } else {
        let lead = Duration::from_hours(rules.reminders.request_hours_before);
        keep_due(request.remind_at, next_reminder(&pending(request), lead, now), now)
    };
    Ok(())
}

/// Hạn chưa xong của một yêu cầu còn mở: phản hồi (khi chưa phản hồi) và thực hiện.
pub(crate) fn pending(request: &Request) -> Vec<Timestamp> {
    if request.closed_at.is_some() {
        return Vec::new();
    }
    let mut deadlines = vec![request.due_at];
    if request.responded_at.is_none() {
        deadlines.push(request.respond_by);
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
async fn open_request(transaction: &TenantTx, id: Uuid) -> Result<Request, Error> {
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

/// Yêu cầu của người dùng, cho bản xuất dữ liệu cá nhân.
pub(crate) async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let requests = tenant
        .db()
        .read()
        .find::<Request>()
        .filter(Request::USER_ID.eq(user_id))
        .order_asc(Request::ID)
        .all()
        .await?;
    let requests: Vec<Value> = requests
        .iter()
        .map(|request| {
            json!({
                "id": request.id,
                "kind": request.kind,
                "status": request.status,
                "details": request.details,
                "received_at": request.received_at,
                "due_at": request.due_at,
                "resolution": request.resolution,
                "closed_at": request.closed_at,
                "evidence": request.evidence.as_deref().and_then(|text| serde_json::from_str::<Value>(text).ok()),
            })
        })
        .collect();
    Ok(Value::Array(requests))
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
