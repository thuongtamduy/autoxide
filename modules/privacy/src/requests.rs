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
use autoxide_kernel::pagination::{Order, Page, PageRequest, SortChoicePageQuery};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::consent::{ConsentInput, GUARDIAN_RELATIONS, Party, REQUEST_CHANNEL, STAFF_CHANNELS};
use crate::entity::{ConsentState, Purpose, Request};
use crate::events::{self, RequestSnapshot};
use crate::intake::{Submitter, check_representative};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE, REQUESTS_READ};
use crate::purposes::purpose_not_found;
use crate::rules::{KINDS, RuleVersion, add_working_days};
use crate::service::{
    PrivacyService, first_reminder, invalid, keep_due, next_reminder, now, one_of, past_moment,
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
    pub guardian: Option<crate::api::Guardian>,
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

/// Bộ lọc và cách sắp danh sách của nhân sự (chưa kiểm: service kiểm, gom mọi lỗi một lần).
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestFilter {
    pub status: Option<String>,
    pub user_id: Option<Uuid>,
    pub kind: Option<String>,
    pub assignee_id: Option<Uuid>,
    /// Chỉ yêu cầu còn mở có hạn thực hiện trước mốc này (bây giờ: đã quá hạn; vài ngày tới: sắp quá hạn).
    pub due_before: Option<Timestamp>,
    /// `received` (mặc định, mới trước) hay `due` (hạn thực hiện, gần nhất trước).
    pub sort: Option<String>,
}

/// Cách sắp danh sách yêu cầu của nhân sự.
const SORTS: [&str; 2] = ["received", "due"];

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
        let actor = Actor::from(principal);
        let by = Submitter { actor, user_id: Some(principal.user_id()), open_cap: None };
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
        let received = past_moment(&mut problems, "received_at", input.received_at, now());
        let by = Submitter {
            actor: Actor::from(principal),
            user_id: Some(principal.user_id()),
            open_cap: None,
        };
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
        invalid(problems)?;
        let rules = self.rules.at(received_at);
        let transaction = tenant.db().begin_write().await?;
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
        let mut request = Request {
            id: Uuid::now_v7(),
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
            updated_at: now(),
            evidence: None,
            lifted_at: None,
            lifted_by: None,
            lift_reason: None,
            subject_deleted_at: None,
            guardian_relation: input.guardian.as_ref().map(|guardian| guardian.relation.clone()),
            guardian_name: input.guardian.map(|guardian| guardian.name.trim().to_owned()),
            refusal_basis: None,
        };
        plan(&mut request, rules, now())?;
        let lead = Duration::from_hours(rules.reminders.request_hours_before);
        request.remind_at = first_reminder(&pending(&request), lead, now());
        transaction.insert(request.clone()).exec().await?;
        let event = events::RequestSubmitted(Change::created(RequestSnapshot::from(&request)));
        let subject = events::request_subject(request.id);
        let actor = by.actor;
        self.outbox.record(&transaction, tenant, actor, subject.clone(), &event).await?;
        // Hạn chế / phản đối có hiệu lực ngay: báo module đang xử lý định kỳ dừng lại.
        crate::restrictions::record_restricted(&self.outbox, &transaction, tenant, actor, &request)
            .await?;
        transaction.commit().await?;
        tracing::info!(request_id = %request.id, kind = %request.kind, "data subject request received");
        Ok(request)
    }

    /// Một trang yêu cầu của mọi người: mới nhận trước theo mặc định, hay hạn gần nhất trước (`sort = due`). Cần
    /// `privacy.requests.read` ở nút gốc. Mỗi cách lọc + sắp có index khớp (`m0012_request_lists`).
    pub(crate) async fn list_requests(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: RequestFilter,
        page: SortChoicePageQuery,
    ) -> Result<Page<Request>, Error> {
        staff(principal, &REQUESTS_READ)?;
        let mut problems = Vec::new();
        if let Some(status) = &filter.status {
            one_of(&mut problems, "status", status, &STATUSES);
        }
        if let Some(kind) = &filter.kind {
            one_of(&mut problems, "kind", kind, &KINDS);
        }
        let sort = filter.sort.as_deref().unwrap_or("received");
        one_of(&mut problems, "sort", sort, &SORTS);
        // Hạn: gần nhất trước; lúc nhận (ID là UUIDv7): mới nhất trước.
        let by_due = sort == "due";
        let page = match page.into_request(if by_due { Order::Asc } else { Order::Desc }) {
            Ok(page) => page,
            Err(error) => {
                return Err(problems
                    .into_iter()
                    .fold(error, |error, field| error.with_field(field)));
            }
        };
        invalid(problems)?;
        let read = tenant.db().read();
        let mut find = read.find::<Request>();
        if let Some(user) = filter.user_id {
            find = find.filter(Request::USER_ID.eq(user));
        }
        if let Some(status) = filter.status {
            find = find.filter(Request::STATUS.eq(status));
        }
        if let Some(kind) = filter.kind {
            find = find.filter(Request::KIND.eq(kind));
        }
        if let Some(assignee) = filter.assignee_id {
            find = find.filter(Request::ASSIGNEE_ID.eq(Some(assignee)));
        }
        if let Some(before) = filter.due_before {
            find = find.filter(Request::CLOSED_AT.is_null()).filter(Request::DUE_AT.lt(before));
        }
        if by_due {
            find.page_by(Request::DUE_AT, |request| request.due_at, Request::ID, &page).await
        } else {
            find.page(Request::ID, &page).await
        }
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

    /// Đóng yêu cầu: `completed` (đã làm) hay `rejected` (không làm, kèm lý do theo luật). Đóng `completed` một yêu
    /// cầu rút đồng ý thì ghi luôn việc rút vào sổ, cùng transaction: cho mục đích nêu trong yêu cầu, hay — không nêu —
    /// cho mọi mục đích người đó còn đồng ý. Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn close_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        outcome: String,
        resolution: String,
        refusal_basis: Option<String>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        // Loại yêu cầu không bao giờ đổi: đọc trước để kiểm căn cứ từ chối cùng các trường khác, báo mọi lỗi một lần.
        let kind = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?
            .kind;
        let mut problems = Vec::new();
        one_of(&mut problems, "outcome", &outcome, &[COMPLETED, REJECTED]);
        let resolution = text(&mut problems, "resolution", &resolution, 1, 5000);
        self.check_refusal(&mut problems, &kind, &outcome, refusal_basis.as_deref());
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
        after.refusal_basis = refusal_basis;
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
        if after.status == COMPLETED && after.kind == "withdraw_consent" {
            // Không nêu mục đích: rút mọi đồng ý còn giữ (của chính người đó hay của cha mẹ / người giám hộ) mà đã có
            // TỪ TRƯỚC lúc ghi yêu cầu — đóng `completed` mà không rút gì thì sai với điều người đó xin; đồng ý đưa ra
            // sau yêu cầu là ý chí mới hơn, giữ (như hạn chế / phản đối: ý chí mới nhất thắng).
            let recorded = crate::restrictions::recorded_millis(&before);
            let before_request = |at: Option<autoxide_kernel::time::Timestamp>| {
                at.is_some_and(|at| at.as_unix_millis() < recorded)
            };
            let purposes = match after.purpose_id {
                Some(purpose_id) => vec![purpose_id],
                None => transaction
                    .find::<ConsentState>()
                    .filter(ConsentState::USER_ID.eq(before.user_id))
                    .all()
                    .await?
                    .into_iter()
                    .filter(|state| {
                        (state.granted && before_request(Some(state.updated_at)))
                            || (state.guardian_granted && before_request(state.guardian_updated_at))
                    })
                    .map(|state| state.purpose_id)
                    .collect(),
            };
            for purpose_id in purposes {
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

    /// `refusal_basis` của lần đóng: chỉ với `rejected`; bắt buộc khi từ chối xoá, rút đồng ý, hạn chế, phản đối (Luật
    /// 91/2025/QH15 Điều 10 khoản 1: rút đồng ý, hạn chế chỉ từ chối theo Điều 19; Điều 14 khoản 2: xoá, thêm trường
    /// hợp vi phạm Điều 4 khoản 3), và phải là căn cứ đang hiệu lực từ chối được loại này (`refuses`).
    fn check_refusal(
        &self,
        problems: &mut Vec<FieldError>,
        kind: &str,
        outcome: &str,
        basis: Option<&str>,
    ) {
        let Some(basis) = basis else {
            if outcome == REJECTED && REFUSAL_NEEDS_BASIS.contains(&kind) {
                problems.push(FieldError::new(
                    "refusal_basis",
                    "required",
                    "is required to refuse this kind of request: name the legal ground (`legal_bases` whose \
                     `refuses` lists it, in `GET /privacy/rules`)",
                ));
            }
            return;
        };
        if outcome != REJECTED {
            problems.push(FieldError::new(
                "refusal_basis",
                "forbidden",
                "is only for a request closed as `rejected`",
            ));
            return;
        }
        let allowed: Vec<&str> = self
            .rules
            .at(now())
            .legal_bases
            .iter()
            .filter(|basis| basis.refuses.iter().any(|refused| refused == kind))
            .map(|basis| basis.key.as_str())
            .collect();
        if allowed.is_empty() {
            problems.push(FieldError::new(
                "refusal_basis",
                "forbidden",
                "is only for refusing a request to delete, withdraw consent, restrict or object",
            ));
            return;
        }
        one_of(problems, "refusal_basis", basis, &allowed);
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
    /// Không chặn khi còn dữ liệu: phần còn lại có thể có căn cứ giữ (Luật 91/2025 Điều 14 khoản 2, 5), nên phần còn lại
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
            .set(Request::REFUSAL_BASIS, after.refusal_basis.clone())
            .filter(Request::ID.eq(after.id))
            .exec()
            .await?;
        let change = Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(after));
        let event = events::RequestUpdated(change);
        let subject = events::request_subject(after.id);
        let actor = Actor::from(principal);
        self.outbox.record(transaction, tenant, actor, subject.clone(), &event).await?;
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

    /// Tài khoản `user_id` đã bị xoá (event `event_id`): xem [`crate::forget::forget_user`].
    pub(crate) async fn forget_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        event_id: Uuid,
    ) -> Result<(), Error> {
        crate::forget::forget_user(Some(&self.outbox), tenant, user_id, event_id).await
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
