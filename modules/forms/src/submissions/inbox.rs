//! Hộp thư quản trị: liệt kê, đọc, đổi trạng thái, xoá bài gửi; xuất CSV; xuất / xoá mọi bài
//! của một email (quyền của chủ dữ liệu). Mỗi bài đọc kèm trường của ĐÚNG phiên bản lúc gửi.

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, count};
use autoxide_kernel::time::Timestamp;
use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::{OrgTarget, Principal, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entity::{export, form, form_version, submission};
use crate::events::{self, SubmissionSnapshot};
use crate::forms::Form;
use crate::forms::fields::{self, Field};
use crate::permissions::{FORMS_EXPORT, FORMS_READ, FORMS_READ_PERSONAL, FORMS_REVIEW};
use crate::service::{FormsService, from_json, now, submission_not_found};

/// Where a submission is in the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SubmissionStatus {
    /// Not looked at yet.
    New,
    /// Looked at.
    Read,
    /// Dealt with; kept.
    Archived,
    /// Held by the anti-spam checks or marked by hand; deleted after
    /// `AUTOXIDE_FORMS_SPAM_RETENTION_DAYS`. Moving it out raises `forms.submission_received`.
    Spam,
}

impl SubmissionStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SubmissionStatus::New => "new",
            SubmissionStatus::Read => "read",
            SubmissionStatus::Archived => "archived",
            SubmissionStatus::Spam => "spam",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<SubmissionStatus> {
        match raw {
            "new" => Some(SubmissionStatus::New),
            "read" => Some(SubmissionStatus::Read),
            "archived" => Some(SubmissionStatus::Archived),
            "spam" => Some(SubmissionStatus::Spam),
            _ => None,
        }
    }
}

/// Một bài gửi, kèm `key` của form và trường của đúng phiên bản lúc gửi.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Submission {
    pub row: submission::Model,
    pub form_key: String,
    /// Đơn vị của form (event của bài gửi nêu `org_id` này).
    pub org_id: Option<Uuid>,
    pub fields: Vec<Field>,
    pub data: Map<String, Value>,
    pub consent: Option<Value>,
    /// Đã che cho người xem này (thiếu `forms.read_personal`): REST trả ETag biến thể riêng (`version::Masked`).
    pub masked: bool,
}

impl Submission {
    pub(crate) fn status(&self) -> SubmissionStatus {
        SubmissionStatus::parse(&self.row.status).unwrap_or(SubmissionStatus::New)
    }
}

/// Bộ lọc hộp thư.
#[derive(Debug, Clone, Default)]
pub(crate) struct InboxFilter {
    /// `None`: mọi trạng thái trừ `spam`.
    pub status: Option<SubmissionStatus>,
    pub search: Option<String>,
}

/// Tóm tắt bài gửi cho event: không có câu trả lời, không có email.
/// Số bài mỗi trang khi xuất CSV.
const EXPORT_PAGE: u32 = 200;

/// Cột của bản xuất CSV: dòng tiêu đề, và `key` của các trường theo thứ tự cột.
pub(crate) struct ExportColumns {
    pub header: Vec<String>,
    pub keys: Vec<String>,
}

/// Tên file của bản xuất: `<key>-submissions.csv`.
pub(crate) fn export_file_name(form: &Form) -> String {
    format!("{}-submissions.csv", form.row.key)
}

/// Nút của bài gửi `found` cho luật ghi: nút của form, form của cả khách thì gốc của khách.
fn write_target(tenant: &TenantContext, found: &Submission) -> OrgTarget {
    OrgTarget::unowned(found.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid))
}

pub(crate) fn summary(
    row: &submission::Model,
    form_key: &str,
    org_id: Option<Uuid>,
) -> SubmissionSnapshot {
    SubmissionSnapshot {
        id: row.id,
        org_id,
        form_id: row.form_id,
        form_key: form_key.to_owned(),
        status: row.status.clone(),
    }
}

/// Submissions of a form by status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct SubmissionCounts {
    pub new: i64,
    pub read: i64,
    pub archived: i64,
    pub spam: i64,
}

impl FormsService {
    /// Số bài gửi theo trạng thái của từng form trong `form_ids`: một câu `GROUP BY` cho cả trang.
    /// Form chưa có bài nào thì vắng trong kết quả.
    pub(crate) async fn submission_counts(
        &self,
        tenant: &TenantContext,
        form_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, SubmissionCounts>, Error> {
        if form_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String, i64)> = tenant
            .db()
            .read()
            .find::<submission::Model>()
            .filter(submission::Model::FORM_ID.is_in(form_ids.iter().copied()))
            .select((submission::Model::FORM_ID, submission::Model::STATUS, count()))
            .group_by(submission::Model::FORM_ID)
            .group_by(submission::Model::STATUS)
            .all()
            .await?;
        let mut counts: HashMap<Uuid, SubmissionCounts> = HashMap::new();
        for (form_id, status, count) in rows {
            let entry = counts.entry(form_id).or_default();
            match SubmissionStatus::parse(&status) {
                Some(SubmissionStatus::New) => entry.new = count,
                Some(SubmissionStatus::Read) => entry.read = count,
                Some(SubmissionStatus::Archived) => entry.archived = count,
                Some(SubmissionStatus::Spam) => entry.spam = count,
                None => {}
            }
        }
        Ok(counts)
    }

    /// Một trang bài gửi của form `form_id`, mới trước (mặc định). Cần `forms.read`.
    pub(crate) async fn list_submissions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        form_id: Uuid,
        filter: &InboxFilter,
        page: &PageRequest,
    ) -> Result<Page<Submission>, Error> {
        principal.may_attempt(&FORMS_READ)?;
        self.check_form_id(tenant, principal, &FORMS_READ, form_id).await?;
        let read = tenant.db().read();
        let mut select =
            read.find::<submission::Model>().filter(submission::Model::FORM_ID.eq(form_id));
        select = match filter.status {
            Some(status) => select.filter(submission::Model::STATUS.eq(status.as_str().to_owned())),
            None => select
                .filter(submission::Model::STATUS.ne(SubmissionStatus::Spam.as_str().to_owned())),
        };
        if let Some(search) = filter.search.as_deref().filter(|search| !search.trim().is_empty()) {
            // Tìm trong câu trả lời làm lộ câu trả lời (bước 54 P8): đòi `forms.read_personal` ở đơn vị của form.
            principal.may_attempt(&FORMS_READ_PERSONAL)?;
            self.require_personal_at_form(tenant, principal, form_id).await?;
            // Cột lưu dạng `search::fold` (chữ thường, bỏ dấu): so chuỗi tìm cùng dạng.
            select = select.filter(
                submission::Model::SEARCH_KEY
                    .contains(&autoxide_kernel::unstable::search::fold(search)),
            );
        }
        let Page { data, pagination } = select.page(submission::Model::ID, page).await?;
        let data = self.describe(tenant, data).await?;
        Ok(Page { data: self.shown(tenant, principal, data).await?, pagination })
    }

    /// Bài gửi cho người xem `principal` (bước 54 P8) — ở service, nên REST và tool MCP như nhau: thiếu
    /// `forms.read_personal` ở đơn vị của form thì câu trả lời, email, địa chỉ trang (bỏ phần query) và dấu vân tay mạng
    /// đã che; có thì lần đọc được ghi audit (dữ liệu nhạy cảm, Luật 91/2025/QH15) trước khi trả. Có quyền mà phiên cần
    /// xác nhận lại: lỗi `step_up_required`, không che lặng lẽ.
    pub(crate) async fn shown(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        found: Vec<Submission>,
    ) -> Result<Vec<Submission>, Error> {
        // `forms.read_personal` theo nút: hỏi một lần cho mỗi đơn vị có trong trang (thường một form, một đơn vị).
        let read = tenant.db().read();
        let mut seen: Vec<(Option<Uuid>, bool)> = Vec::new();
        let mut shown = Vec::with_capacity(found.len());
        let mut read_ids = Vec::new();
        for submission in found {
            let personal = match seen.iter().find(|(org, _)| *org == submission.org_id) {
                Some((_, personal)) => *personal,
                None => {
                    let org = submission.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
                    let target = OrgTarget::unowned(org);
                    let personal = principal
                        .sees_personal_at(&read, FORMS_READ_PERSONAL.as_ref(), target)
                        .await?;
                    seen.push((submission.org_id, personal));
                    personal
                }
            };
            if personal {
                read_ids.push(submission.row.id);
                shown.push(submission);
            } else {
                shown.push(masked(submission));
            }
        }
        self.sensitive
            .record(tenant, principal, "forms", "forms.submission", &read_ids, &["data", "email"])
            .await?;
        Ok(shown)
    }

    /// Bài gửi `id`. Cần `forms.read`.
    pub(crate) async fn get_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Submission, Error> {
        principal.may_attempt(&FORMS_READ)?;
        let found = self.find_submission(tenant, id).await?;
        self.check_submission(tenant, principal, &FORMS_READ, &found).await?;
        self.shown(tenant, principal, vec![found])
            .await?
            .pop()
            .ok_or_else(|| submission_not_found(id))
    }

    /// `permission` phủ form của bài gửi; không phủ → như không có bài (404).
    async fn check_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &ScopedPermission,
        found: &Submission,
    ) -> Result<(), Error> {
        let id = found.row.id;
        self.check_form_id(tenant, principal, permission, found.row.form_id).await.map_err(
            |error| {
                if error.code() == "forms.not_found" { submission_not_found(id) } else { error }
            },
        )
    }

    pub(crate) async fn find_submission(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Submission, Error> {
        let row = tenant
            .db()
            .read()
            .find::<submission::Model>()
            .filter(submission::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| submission_not_found(id))?;
        self.describe(tenant, vec![row])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::internal("describe returned nothing"))
    }

    /// Đổi trạng thái bài gửi `id`. Cần `forms.review`. Ra khỏi `spam` thì phát thêm
    /// `forms.submission_received` (thông báo cho quản trị viên như bài mới).
    pub(crate) async fn set_submission_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: SubmissionStatus,
        expected: Option<Timestamp>,
    ) -> Result<Submission, Error> {
        principal.may_attempt(&FORMS_REVIEW)?;
        // Có quyền mà phiên cần xác nhận lại: báo TRƯỚC khi ghi (sau commit mới báo thì client gọi lại sẽ ghi hai lần).
        principal.sees_personal(FORMS_READ_PERSONAL.as_ref())?;
        let before = self.find_submission(tenant, id).await?;
        self.check_submission(tenant, principal, &FORMS_REVIEW, &before).await?;
        if expected.is_some_and(|expected| expected != before.row.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        if before.status() == status {
            return self
                .shown(tenant, principal, vec![before])
                .await?
                .pop()
                .ok_or_else(|| submission_not_found(id));
        }
        let now = now();
        let mut row = before.row.clone();
        row.status = status.as_str().to_owned();
        if status != SubmissionStatus::Spam {
            row.spam_reason = None;
        }
        row.updated_at = now;
        let transaction = tenant.db().begin_write().await?;
        // Lệnh ghi: luật ghi ở nút của form, trong transaction (nút đang khoá → `org_frozen`).
        principal
            .require_write_at(&transaction, &FORMS_REVIEW, write_target(tenant, &before))
            .await?;
        let after = transaction
            .update::<submission::Model>()
            .set(submission::Model::STATUS, row.status.clone())
            .set(submission::Model::SPAM_REASON, row.spam_reason.clone())
            .set(submission::Model::UPDATED_AT, row.updated_at)
            .filter(submission::Model::ID.eq(row.id))
            .filter(submission::Model::UPDATED_AT.eq(expected.unwrap_or(before.row.updated_at)))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(autoxide_kernel::version::changed)?;
        let actor = Actor::from(principal);
        let subject = events::submission_subject(id);
        let change = Change::updated(
            summary(&before.row, &before.form_key, before.org_id),
            summary(&after, &before.form_key, before.org_id),
        );
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                subject.clone(),
                &events::SubmissionStatusChanged(change),
            )
            .await?;
        if before.status() == SubmissionStatus::Spam {
            let received = Change::created(summary(&after, &before.form_key, before.org_id));
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::SubmissionReceived(received))
                .await?;
        }
        transaction.commit().await?;
        let after = Submission { row: after, ..before };
        self.shown(tenant, principal, vec![after])
            .await?
            .pop()
            .ok_or_else(|| submission_not_found(id))
    }

    /// Xoá bài gửi `id`. Cần `forms.review`.
    pub(crate) async fn delete_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.may_attempt(&FORMS_REVIEW)?;
        let before = self.find_submission(tenant, id).await?;
        self.check_submission(tenant, principal, &FORMS_REVIEW, &before).await?;
        let transaction = tenant.db().begin_write().await?;
        // Lệnh ghi: luật ghi ở nút của form, trong transaction (nút đang khoá → `org_frozen`).
        principal
            .require_write_at(&transaction, &FORMS_REVIEW, write_target(tenant, &before))
            .await?;
        let deleted = transaction
            .delete::<submission::Model>()
            .filter(submission::Model::ID.eq(id))
            .exec()
            .await?;
        if deleted == 0 {
            return Err(submission_not_found(id));
        }
        let change = Change::deleted(summary(&before.row, &before.form_key, before.org_id));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::submission_subject(id),
                &events::SubmissionDeleted(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Mọi bài gửi của email `email` (yêu cầu xuất dữ liệu của chủ dữ liệu; xem
    /// [`rows_of_email`]). Cần `forms.export`.
    pub(crate) async fn submissions_of_email(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<Vec<Submission>, Error> {
        principal.may_attempt(&FORMS_EXPORT)?;
        // Câu trả lời đầy đủ, có thể của người khác nhắc tới email này (bước 54 P8): cần `forms.read_personal`, có audit.
        principal.may_attempt(&FORMS_READ_PERSONAL)?;
        self.require_whole_tenant(tenant, principal, &FORMS_EXPORT).await?;
        self.require_whole_tenant(tenant, principal, &FORMS_READ_PERSONAL).await?;
        let email = checked_email(email)?;
        let mut rows = rows_of_email(&tenant.db().read(), &email).await?;
        rows.sort_by_key(|row| row.id);
        let found = self.describe(tenant, rows).await?;
        self.shown(tenant, principal, found).await
    }

    /// Xoá hẳn mọi bài gửi của email `email` (yêu cầu xoá của chủ dữ liệu; xem
    /// [`rows_of_email`]). Cần `forms.export`. Event không mang email. Trả số bài đã xoá.
    pub(crate) async fn erase_email(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
    ) -> Result<u64, Error> {
        principal.may_attempt(&FORMS_EXPORT)?;
        self.require_whole_tenant(tenant, principal, &FORMS_EXPORT).await?;
        let email = checked_email(email)?;
        let transaction = tenant.db().begin_write().await?;
        let rows = rows_of_email(&transaction, &email).await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let form_ids: Vec<Uuid> =
            rows.iter().map(|row| row.form_id).collect::<HashSet<_>>().into_iter().collect();
        let deleted = transaction
            .delete::<submission::Model>()
            .filter(submission::Model::ID.is_in(ids.clone()))
            .exec()
            .await?;
        let change = events::SubmissionsErased {
            before: events::ErasedSubmissions { submission_ids: ids, count: deleted },
        };
        self.outbox.record(&transaction, tenant, Actor::from(principal), None, &change).await?;
        transaction.commit().await?;
        tracing::info!(count = deleted, "submissions of an email address erased");
        // File xuất của các form đó có thể còn chứa bài vừa xoá: xoá hết (sau transaction — nơi
        // lưu có thể ở xa). Xoá file lỗi thì dòng còn lại, job dọn hằng ngày thử lại.
        let exports = self.exports_of(tenant, form_ids).await?;
        self.purge_exports(tenant, exports).await?;
        Ok(deleted)
    }

    /// Cột của bản xuất: cột cố định, rồi trường của phiên bản hiện hành, rồi trường chỉ có ở
    /// phiên bản cũ.
    pub(crate) async fn export_columns(
        &self,
        tenant: &TenantContext,
        form: &Form,
    ) -> Result<ExportColumns, Error> {
        let form_id = form.row.id;
        let versions = self.versions(tenant, &[form_id]).await?;
        let mut keys: Vec<String> = form.fields.iter().map(|field| field.key.clone()).collect();
        let mut older: Vec<(&i32, &Vec<Field>)> = versions
            .iter()
            .filter(|((id, _), _)| *id == form_id)
            .map(|((_, v), f)| (v, f))
            .collect();
        older.sort_by(|a, b| b.0.cmp(a.0));
        for (_, fields) in older {
            for field in fields {
                if !keys.contains(&field.key) {
                    keys.push(field.key.clone());
                }
            }
        }
        let mut header: Vec<String> = [
            "id",
            "created_at",
            "status",
            "form_version",
            "locale",
            "email",
            "page_url",
            "referrer",
        ]
        .map(str::to_owned)
        .to_vec();
        header.extend(keys.iter().cloned());
        Ok(ExportColumns { header, keys })
    }

    /// Một trang (200 bài, cũ trước) của bản xuất, sau bài `after`: các dòng, và con trỏ của
    /// trang sau (`None`: hết).
    pub(crate) async fn export_page(
        &self,
        tenant: &TenantContext,
        form_id: Uuid,
        status: Option<SubmissionStatus>,
        ids: &[Uuid],
        keys: &[String],
        after: Option<Uuid>,
    ) -> Result<(Vec<Vec<String>>, Option<Uuid>), Error> {
        let mut page = PageRequest::first(EXPORT_PAGE, Order::Asc);
        if let Some(after) = after {
            page = page.after(after);
        }
        let read = tenant.db().read();
        let mut select =
            read.find::<submission::Model>().filter(submission::Model::FORM_ID.eq(form_id));
        // Chọn từng bài (`ids`): xuất đúng các bài đó, kể cả bài rác, trừ khi lọc thêm `status`.
        select = match (status, ids.is_empty()) {
            (Some(status), _) => {
                select.filter(submission::Model::STATUS.eq(status.as_str().to_owned()))
            }
            (None, true) => select
                .filter(submission::Model::STATUS.ne(SubmissionStatus::Spam.as_str().to_owned())),
            (None, false) => select,
        };
        if !ids.is_empty() {
            select = select.filter(submission::Model::ID.is_in(ids.iter().copied()));
        }
        let found = select.page(submission::Model::ID, &page).await?;
        let mut rows = Vec::with_capacity(found.data.len());
        for row in &found.data {
            let data: Map<String, Value> = from_json(&row.data)?;
            let mut cells = vec![
                row.id.to_string(),
                row.created_at.to_rfc3339(),
                row.status.clone(),
                row.form_version.to_string(),
                row.locale.clone().unwrap_or_default(),
                row.email.clone().unwrap_or_default(),
                row.page_url.clone().unwrap_or_default(),
                row.referrer.clone().unwrap_or_default(),
            ];
            cells.extend(
                keys.iter().map(|key| data.get(key).map(fields::display).unwrap_or_default()),
            );
            rows.push(cells);
        }
        let next = found.pagination.next_cursor.as_deref().and_then(|cursor| cursor.parse().ok());
        Ok((rows, next))
    }

    /// Đọc `rows` ra kèm `key` của form và trường của đúng phiên bản.
    pub(crate) async fn describe(
        &self,
        tenant: &TenantContext,
        rows: Vec<submission::Model>,
    ) -> Result<Vec<Submission>, Error> {
        let form_ids: Vec<Uuid> =
            rows.iter().map(|row| row.form_id).collect::<HashSet<_>>().into_iter().collect();
        let forms: HashMap<Uuid, (String, Option<Uuid>)> = tenant
            .db()
            .read()
            .find::<form::Model>()
            .filter(form::Model::ID.is_in(form_ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, (row.key, row.org_id)))
            .collect();
        let versions = self.versions(tenant, &form_ids).await?;
        rows.into_iter()
            .map(|row| {
                let fields =
                    versions.get(&(row.form_id, row.form_version)).cloned().unwrap_or_default();
                let (form_key, org_id) = forms.get(&row.form_id).cloned().unwrap_or_default();
                Ok(Submission {
                    form_key,
                    org_id,
                    data: from_json(&row.data)?,
                    consent: consent_of(&row)?,
                    fields,
                    row,
                    masked: false,
                })
            })
            .collect()
    }

    /// Ảnh chụp trường của mọi phiên bản các form `form_ids`, theo (form, phiên bản).
    async fn versions(
        &self,
        tenant: &TenantContext,
        form_ids: &[Uuid],
    ) -> Result<HashMap<(Uuid, i32), Vec<Field>>, Error> {
        if form_ids.is_empty() {
            return Ok(HashMap::new());
        }
        tenant
            .db()
            .read()
            .find::<form_version::Model>()
            .filter(form_version::Model::FORM_ID.is_in(form_ids.to_vec()))
            .all()
            .await?
            .into_iter()
            .map(|row| Ok(((row.form_id, row.version), from_json(&row.fields)?)))
            .collect()
    }
}

/// Bỏ `created_by` khỏi form của một người dùng đã bị xoá.
pub(crate) async fn forget_creator(tenant: &TenantContext, user_id: Uuid) -> Result<u64, Error> {
    let transaction = tenant.db().begin_write().await?;
    let updated = transaction
        .update::<form::Model>()
        .set(form::Model::CREATED_BY, None)
        .filter(form::Model::CREATED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    transaction
        .update::<export::Model>()
        .set(export::Model::REQUESTED_BY, None)
        .filter(export::Model::REQUESTED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(updated)
}

/// Form do người dùng `user_id` tạo (cho bản xuất dữ liệu cá nhân).
pub(crate) async fn forms_created_by(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<Form>, Error> {
    tenant
        .db()
        .read()
        .find::<form::Model>()
        .filter(form::Model::CREATED_BY.eq(Some(user_id)))
        .all()
        .await?
        .into_iter()
        .map(Form::parse)
        .collect()
}

/// Bài gửi của email `email` (đã chuẩn hoá): email người gửi (cột `email`) là nó, HOẶC một câu
/// trả lời nào đó đúng bằng địa chỉ đó (vd trường email thứ hai "email người được giới thiệu").
///
/// Lọc thô trong database (cột `email`, hoặc `search_key` — chữ của mọi câu trả lời đã qua
/// `search::fold` — có chứa địa chỉ; `LIKE` chạy giống nhau trên SQLite và Postgres), rồi giữ
/// đúng những bài có câu trả lời BẰNG địa chỉ sau khi chuẩn hoá. Quét `search_key` không dùng được
/// index — chấp nhận được cho yêu cầu hiếm của chủ dữ liệu.
async fn rows_of_email<H>(db: &H, email: &str) -> Result<Vec<submission::Model>, Error>
where
    H: Queries,
    autoxide_kernel::db::Tenant: AcceptedBy<H::Access>,
{
    let rows = db
        .find::<submission::Model>()
        .filter(
            Cond::any()
                .with(submission::Model::EMAIL.eq(Some(email.to_owned())))
                // Cột lưu dạng `search::fold` (chữ thường, bỏ dấu): so chuỗi tìm cùng dạng.
                .with(
                    submission::Model::SEARCH_KEY
                        .contains(&autoxide_kernel::unstable::search::fold(email)),
                ),
        )
        .all()
        .await?;
    let mut matched = Vec::with_capacity(rows.len());
    for row in rows {
        if row.email.as_deref() == Some(email) || answers_contain(&row.data, email)? {
            matched.push(row);
        }
    }
    Ok(matched)
}

/// Có câu trả lời nào (chuỗi, hay một phần tử của mảng) đúng bằng `email` sau khi chuẩn hoá.
fn answers_contain(data: &str, email: &str) -> Result<bool, Error> {
    let data: Map<String, Value> = from_json(data)?;
    let equal = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| autoxide_kernel::unstable::email::normalize(text) == email)
    };
    Ok(data.values().any(|value| match value {
        Value::Array(items) => items.iter().any(equal),
        other => equal(other),
    }))
}

/// Email của yêu cầu xuất / xoá, đã chuẩn hoá; sai dạng thì 422.
fn checked_email(email: &str) -> Result<String, Error> {
    let mut problems = Vec::new();
    autoxide_kernel::unstable::email::checked(email, "email", &mut problems)
        .ok_or_else(|| Error::validation(problems))
}

/// Bằng chứng đồng ý của bài, kèm dấu vết IP lấy từ cột của bài: chỉ giữ một bản, nên khi hạn lưu IP xoá cột thì
/// bằng chứng cũng hết dấu vết IP (bản chép trong JSON trước đây sống mãi).
fn consent_of(row: &submission::Model) -> Result<Option<Value>, Error> {
    let Some(text) = row.consent.as_deref() else {
        return Ok(None);
    };
    let mut consent: Value = from_json(text)?;
    if let Some(object) = consent.as_object_mut() {
        let fingerprint = row.ip_fingerprint.clone().map_or(Value::Null, Value::String);
        object.insert("ip_fingerprint".to_owned(), fingerprint);
    }
    Ok(Some(consent))
}

/// Bài gửi đã che: mỗi câu trả lời thành `•••` (giữ khoá trường), email thành `a•••@example.com`.
fn masked(mut found: Submission) -> Submission {
    use autoxide_kernel::privacy::{MASK, mask_email, mask_url};
    for value in found.data.values_mut() {
        *value = Value::String(MASK.to_owned());
    }
    found.row.data = Value::Object(found.data.clone()).to_string();
    found.row.email = found.row.email.as_deref().map(mask_email);
    found.masked = true;
    found.row.page_url = found.row.page_url.as_deref().map(mask_url);
    found.row.referrer = found.row.referrer.as_deref().map(mask_url);
    found.row.ip_fingerprint = found.row.ip_fingerprint.as_ref().map(|_| MASK.to_owned());
    if let Some(Value::Object(consent)) = found.consent.as_mut()
        && let Some(fingerprint) = consent.get_mut("ip_fingerprint")
        && !fingerprint.is_null()
    {
        *fingerprint = Value::String(MASK.to_owned());
    }
    found
}
