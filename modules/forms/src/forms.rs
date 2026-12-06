//! Định nghĩa form: tạo, đọc, liệt kê, sửa, xoá. Đổi danh sách trường thì tăng `version` và
//! chụp lại trường vào `forms_form_versions`: bài gửi cũ luôn đọc được với nhãn lúc gửi.

pub(crate) mod fields;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{AcceptedBy, Col, Queries, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{form, form_version, submission};
use crate::events::{self, FormSnapshot};
use crate::forms::fields::{Field, FieldType, Localized};
use crate::permissions::{FORMS_MANAGE, FORMS_READ};
use crate::service::{
    FormsService, form_not_found, from_json, is_unique_violation, now, to_i32, to_json,
};

const KEY_MAX: usize = 50;
const NAME_MAX: usize = 200;
const MESSAGE_MAX: usize = 1000;
const ORIGINS_MAX: usize = 20;
const NOTIFY_MAX: usize = 20;
const LIMIT_MAX: u32 = 100_000;
const RETENTION_MAX: u32 = 36_500;

/// Whether a form takes submissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FormStatus {
    /// Takes submissions.
    Open,
    /// Shown as closed; submissions are refused with `forms.closed`.
    Closed,
}

impl FormStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FormStatus::Open => "open",
            FormStatus::Closed => "closed",
        }
    }
}

/// Một form, cột JSON đã đọc ra.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    pub row: form::Model,
    pub fields: Vec<Field>,
    pub allowed_origins: Vec<String>,
    pub success_message: Localized,
    pub notify_emails: Vec<String>,
}

impl Form {
    pub(crate) fn parse(row: form::Model) -> Result<Form, Error> {
        Ok(Form {
            fields: from_json(&row.fields)?,
            allowed_origins: from_json(&row.allowed_origins)?,
            success_message: from_json(&row.success_message)?,
            notify_emails: from_json(&row.notify_emails)?,
            row,
        })
    }

    pub(crate) fn status(&self) -> FormStatus {
        if self.row.status == "open" { FormStatus::Open } else { FormStatus::Closed }
    }

    /// Phạm vi của token form (`GET /api/v1/antispam/token?scope=…`).
    pub(crate) fn scope(&self) -> String {
        scope(&self.row.key)
    }

    /// Tóm tắt cho event: không có email nhận thông báo hay trường.
    fn summary(&self) -> FormSnapshot {
        FormSnapshot {
            id: self.row.id,
            org_id: self.row.org_id,
            key: self.row.key.clone(),
            name: self.row.name.clone(),
            status: self.row.status.clone(),
            version: self.row.version,
            fields_changed: None,
            submissions_deleted: None,
        }
    }
}

pub(crate) fn scope(key: &str) -> String {
    format!("forms:{key}")
}

/// Các trường sửa được; `None` giữ nguyên (khi tạo: giá trị mặc định).
#[derive(Debug, Clone, Default)]
pub(crate) struct FormInput {
    /// Nút sở hữu form (chỉ khi tạo); `None`: form của cả khách.
    pub org_id: Option<Uuid>,
    pub key: Option<String>,
    pub name: Option<String>,
    pub status: Option<FormStatus>,
    pub fields: Option<Vec<Field>>,
    pub allowed_origins: Option<Vec<String>>,
    pub success_message: Option<Localized>,
    pub notify_emails: Option<Vec<String>>,
    /// `Some(None)`: bỏ.
    pub reply_to_field: Option<Option<String>>,
    pub ip_limit_per_hour: Option<Option<u32>>,
    pub email_limit_per_hour: Option<Option<u32>>,
    pub retention_days: Option<Option<u32>>,
}

impl FormsService {
    /// Tạo form (mở nhận bài ngay, trừ khi `status` là `closed`). Cần `forms.manage`; đặt
    /// `notify_emails` cần thêm `forms.read`.
    pub(crate) async fn create_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: FormInput,
    ) -> Result<Form, Error> {
        principal.require(&FORMS_MANAGE)?;
        let mut problems = Vec::new();
        for (name, missing) in [
            ("key", input.key.is_none()),
            ("name", input.name.is_none()),
            ("fields", input.fields.is_none()),
        ] {
            if missing {
                problems.push(FieldError::new(name, "required", "is required"));
            }
        }
        let now = now();
        let org_id = input.org_id;
        let blank = form::Model {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            org_id,
            key: String::new(),
            name: String::new(),
            status: FormStatus::Open.as_str().to_owned(),
            fields: "[]".to_owned(),
            version: 1,
            allowed_origins: "[]".to_owned(),
            success_message: "{}".to_owned(),
            notify_emails: "[]".to_owned(),
            reply_to_field: None,
            ip_limit_per_hour: None,
            email_limit_per_hour: None,
            retention_days: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        let mut candidate = Form::parse(blank)?;
        let sets_notify = input.notify_emails.as_ref().is_some_and(|emails| !emails.is_empty());
        if sets_notify {
            // Thư báo mang câu trả lời đầy đủ tới hộp thư người nhận (bước 54 P8).
            principal.require(&FORMS_READ)?;
            principal.require(&crate::permissions::FORMS_READ_PERSONAL)?;
        }
        self.apply(&mut candidate, input, &mut problems)?;
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        // Form của nút: cần `forms.manage` ở nút đó (nút đang khoá thì từ chối); form của cả khách:
        // cần nó cho cả khách.
        let at = OrgTarget::new(org_id.map_or(root_of(tenant.id()), OrgId::from_uuid), None);
        principal.require_write_at(&transaction, &FORMS_MANAGE, at).await?;
        if sets_notify {
            // `forms.read_personal` theo nút: phải phủ đơn vị của form mới cho thư báo mang câu trả lời đầy đủ.
            principal
                .require_at(&transaction, &crate::permissions::FORMS_READ_PERSONAL, at)
                .await?;
        }
        if key_taken(&transaction, &candidate.row.key, None).await? {
            return Err(key_conflict(&candidate.row.key));
        }
        let row = candidate.row.clone();
        match transaction.insert(row.clone()).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {
                return Err(key_conflict(&candidate.row.key));
            }
            Err(error) => return Err(error),
        }
        snapshot(&transaction, tenant, &row, now).await?;
        let created = Form::parse(row)?;
        let event = events::FormCreated(Change::created(created.summary()));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::form_subject(created.row.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(form_id = %created.row.id, "form created");
        Ok(created)
    }

    /// Form `id`. Cần `forms.read`.
    pub(crate) async fn get_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Form, Error> {
        principal.require(&FORMS_READ)?;
        let form = self.find_form(tenant, id).await?;
        self.check_form(tenant, principal, &FORMS_READ, &form.row).await?;
        Ok(form)
    }

    /// `permission` phủ form `form_id` (bài gửi, bản xuất của form đó); không có hay không phủ →
    /// 404 `forms.not_found`.
    pub(crate) async fn check_form_id(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        form_id: Uuid,
    ) -> Result<(), Error> {
        let row = tenant
            .db()
            .read()
            .find::<form::Model>()
            .filter(form::Model::ID.eq(form_id))
            .one()
            .await?
            .ok_or_else(form_not_found)?;
        self.check_form(tenant, principal, permission, &row).await
    }

    /// Việc trên dữ liệu của cả khách (vd mọi bài gửi của một email): cần `permission` cho cả
    /// khách, không chỉ một nhánh.
    pub(crate) async fn require_whole_tenant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
    ) -> Result<(), Error> {
        let at = OrgTarget::new(root_of(tenant.id()), None);
        principal.require_at(&tenant.db().read(), permission, at).await
    }

    /// `forms.read_personal` phủ đơn vị của form `form_id` (người gọi đã thấy form qua quyền khác): không phủ → 403 nêu
    /// tên permission (`permission_denied` / `org_out_of_scope`), không phải 404 — họ biết form có, cần biết phải xin gì.
    pub(crate) async fn require_personal_at_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        form_id: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        let row = read
            .find::<form::Model>()
            .filter(form::Model::ID.eq(form_id))
            .one()
            .await?
            .ok_or_else(form_not_found)?;
        principal
            .require_at(&read, &crate::permissions::FORMS_READ_PERSONAL, form_target(tenant, &row))
            .await
    }

    /// `permission` phủ form `row`; không phủ → như không có form (404, không lộ form tồn tại).
    pub(crate) async fn check_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        row: &form::Model,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        match principal.require_at(&read, permission, form_target(tenant, row)).await {
            Err(error) if error.code() == "org_out_of_scope" => Err(form_not_found()),
            other => other,
        }
    }

    pub(crate) async fn find_form(&self, tenant: &TenantContext, id: Uuid) -> Result<Form, Error> {
        let row = tenant
            .db()
            .read()
            .find::<form::Model>()
            .filter(form::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(form_not_found)?;
        Form::parse(row)
    }

    /// Các form có khoá trong `keys` (khối `forms.embed` của một trang), một câu truy vấn.
    pub(crate) async fn find_by_keys(
        &self,
        tenant: &TenantContext,
        keys: &[String],
    ) -> Result<Vec<Form>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        tenant
            .db()
            .read()
            .find::<form::Model>()
            .filter(form::Model::KEY.is_in(keys.iter().cloned()))
            .all()
            .await?
            .into_iter()
            .map(Form::parse)
            .collect()
    }

    /// Form có `key` (cho endpoint công khai).
    pub(crate) async fn find_by_key(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<Form, Error> {
        let row = tenant
            .db()
            .read()
            .find::<form::Model>()
            .filter(form::Model::KEY.eq(key.trim().to_owned()))
            .one()
            .await?
            .ok_or_else(form_not_found)?;
        Form::parse(row)
    }

    /// Một trang form, mới trước (mặc định). Cần `forms.read`.
    pub(crate) async fn list_forms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<FormStatus>,
        owner_org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Form>, Error> {
        principal.require(&FORMS_READ)?;
        // Form của cả khách (`org_id` NULL) chỉ hiện với người có quyền cho cả khách.
        let scope =
            principal.scope(&FORMS_READ, form::Model::ORG_ID, None::<Col<form::Model, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<form::Model>().filter(scope);
        if let Some(org) = owner_org {
            select = select.filter(form::Model::ORG_ID.eq(Some(org)));
        }
        if let Some(status) = status {
            select = select.filter(form::Model::STATUS.eq(status.as_str().to_owned()));
        }
        let found = select.page(form::Model::ID, page).await?;
        let Page { data, pagination } = found;
        let data = data.into_iter().map(Form::parse).collect::<Result<Vec<_>, _>>()?;
        Ok(Page { data, pagination })
    }

    /// Sửa form `id`. Cần `forms.manage`; đổi `notify_emails` cần thêm `forms.read` (mail báo
    /// chứa câu trả lời: không có quyền đọc bài thì không được tự chuyển bài về hộp thư mình).
    /// Đổi trường thì tăng `version`.
    pub(crate) async fn update_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: FormInput,
        expected: Option<Timestamp>,
    ) -> Result<Form, Error> {
        principal.require(&FORMS_MANAGE)?;
        let before = self.find_form(tenant, id).await?;
        self.check_form(tenant, principal, &FORMS_MANAGE, &before.row).await?;
        if expected.is_some_and(|expected| expected != before.row.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let mut problems = Vec::new();
        let mut candidate = before.clone();
        let notify_given = input.notify_emails.is_some();
        self.apply(&mut candidate, input, &mut problems)?;
        // So danh sách đã chuẩn hoá; gửi lại đúng danh sách cũ (vd client gửi cả form) thì không
        // cần thêm quyền.
        let notify_problem =
            problems.iter().any(|problem| problem.field.starts_with("notify_emails"));
        if notify_given && (candidate.notify_emails != before.notify_emails || notify_problem) {
            principal.require(&FORMS_READ)?;
            principal.require(&crate::permissions::FORMS_READ_PERSONAL)?;
            // Theo nút: `forms.read_personal` phải phủ đơn vị của form.
            self.require_personal_at_form(tenant, principal, before.row.id).await?;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let now = now();
        let fields_changed = candidate.fields != before.fields;
        if fields_changed {
            candidate.row.version = before.row.version + 1;
        }
        candidate.row.updated_at = now;
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &FORMS_MANAGE, form_target(tenant, &before.row))
            .await?;
        if candidate.row.key != before.row.key
            && key_taken(&transaction, &candidate.row.key, Some(id)).await?
        {
            return Err(key_conflict(&candidate.row.key));
        }
        let mut row = before.row.clone();
        let next = candidate.row.clone();
        row.key = next.key;
        row.name = next.name;
        row.status = next.status;
        row.fields = next.fields;
        row.version = next.version;
        row.allowed_origins = next.allowed_origins;
        row.success_message = next.success_message;
        row.notify_emails = next.notify_emails;
        row.reply_to_field = next.reply_to_field;
        row.ip_limit_per_hour = next.ip_limit_per_hour;
        row.email_limit_per_hour = next.email_limit_per_hour;
        row.retention_days = next.retention_days;
        row.updated_at = now;
        // Phiên bản đã đọc (`If-Match`), hay ít nhất "chưa ai sửa từ lúc đọc ở trên".
        use form::Model as M;
        let updated = transaction
            .update::<M>()
            .set(M::KEY, row.key.clone())
            .set(M::NAME, row.name.clone())
            .set(M::STATUS, row.status.clone())
            .set(M::FIELDS, row.fields.clone())
            .set(M::VERSION, row.version)
            .set(M::ALLOWED_ORIGINS, row.allowed_origins.clone())
            .set(M::SUCCESS_MESSAGE, row.success_message.clone())
            .set(M::NOTIFY_EMAILS, row.notify_emails.clone())
            .set(M::REPLY_TO_FIELD, row.reply_to_field.clone())
            .set(M::IP_LIMIT_PER_HOUR, row.ip_limit_per_hour)
            .set(M::EMAIL_LIMIT_PER_HOUR, row.email_limit_per_hour)
            .set(M::RETENTION_DAYS, row.retention_days)
            .set(M::UPDATED_AT, row.updated_at)
            .filter(M::ID.eq(row.id))
            .filter(M::UPDATED_AT.eq(expected.unwrap_or(before.row.updated_at)))
            .returning()
            .await;
        let after = match updated {
            Ok(rows) => rows.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?,
            Err(error) if is_unique_violation(&error) => {
                return Err(key_conflict(&candidate.row.key));
            }
            Err(error) => return Err(error),
        };
        if fields_changed {
            snapshot(&transaction, tenant, &after, now).await?;
        }
        let after = Form::parse(after)?;
        let summary = FormSnapshot { fields_changed: Some(fields_changed), ..after.summary() };
        let event = events::FormUpdated(Change::updated(before.summary(), summary));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::form_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Bản sao của form `id` (trường, nguồn được gửi, câu cảm ơn, giới hạn, email nhận thông báo),
    /// cùng nút sở hữu, ở trạng thái `closed` để không nhận bài trước khi người quản trị mở. Không
    /// chép bài gửi. `key` bỏ trống: `<key>-copy`, trùng thì `<key>-copy-2`, `-3`… Cần `forms.read`
    /// (đọc bản gốc) và `forms.manage` (tạo).
    pub(crate) async fn duplicate_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        key: Option<String>,
        name: Option<String>,
    ) -> Result<Form, Error> {
        principal.require(&FORMS_MANAGE)?;
        let source = self.get_form(tenant, principal, id).await?;
        let key = match key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty()) {
            Some(key) => key,
            None => self.free_copy_key(tenant, &source.row.key).await?,
        };
        let name = name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| copy_name(&source.row.name));
        let to_u32 = |value: Option<i32>| value.and_then(|value| u32::try_from(value).ok());
        let input = FormInput {
            org_id: source.row.org_id,
            key: Some(key),
            name: Some(name),
            status: Some(FormStatus::Closed),
            fields: Some(source.fields),
            allowed_origins: Some(source.allowed_origins),
            success_message: Some(source.success_message),
            notify_emails: Some(source.notify_emails),
            reply_to_field: Some(source.row.reply_to_field),
            ip_limit_per_hour: Some(to_u32(source.row.ip_limit_per_hour)),
            email_limit_per_hour: Some(to_u32(source.row.email_limit_per_hour)),
            retention_days: Some(to_u32(source.row.retention_days)),
        };
        self.create_form(tenant, principal, input).await
    }

    /// Key chưa dùng cho bản sao của form `key`: `<key>-copy`, rồi `-copy-2`, `-copy-3`…
    async fn free_copy_key(&self, tenant: &TenantContext, key: &str) -> Result<String, Error> {
        let read = tenant.db().read();
        for n in 1..=100 {
            let suffix = if n == 1 { "-copy".to_owned() } else { format!("-copy-{n}") };
            // Cắt phần gốc cho vừa `KEY_MAX` (key chỉ có chữ ASCII nên cắt theo byte an toàn) và
            // không để `-` ở cuối phần gốc.
            let room = KEY_MAX.saturating_sub(suffix.len());
            let base = key.get(..room.min(key.len())).unwrap_or(key).trim_end_matches('-');
            let candidate = format!("{base}{suffix}");
            if !key_taken(&read, &candidate, None).await? {
                return Ok(candidate);
            }
        }
        Err(key_conflict(&format!("{key}-copy")))
    }

    /// Xoá form `id` cùng mọi phiên bản và mọi bài gửi của nó. Cần `forms.manage`.
    pub(crate) async fn delete_form(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&FORMS_MANAGE)?;
        let before = self.find_form(tenant, id).await?;
        self.check_form(tenant, principal, &FORMS_MANAGE, &before.row).await?;
        if expected.is_some_and(|expected| expected != before.row.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &FORMS_MANAGE, form_target(tenant, &before.row))
            .await?;
        let deleted = transaction
            .delete::<form::Model>()
            .filter(form::Model::ID.eq(id))
            .filter(form::Model::UPDATED_AT.eq(expected.unwrap_or(before.row.updated_at)))
            .exec()
            .await?;
        if deleted == 0 {
            return Err(autoxide_kernel::version::changed());
        }
        transaction
            .delete::<form_version::Model>()
            .filter(form_version::Model::FORM_ID.eq(id))
            .exec()
            .await?;
        let submissions = transaction
            .delete::<submission::Model>()
            .filter(submission::Model::FORM_ID.eq(id))
            .exec()
            .await?;
        let summary = FormSnapshot { submissions_deleted: Some(submissions), ..before.summary() };
        let event = events::FormDeleted(Change::deleted(summary));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::form_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(form_id = %id, submissions = submissions, "form deleted");
        // File xuất của form chứa bài vừa xoá (sau transaction: nơi lưu có thể ở xa).
        let exports = self.exports_of(tenant, vec![id]).await?;
        self.purge_exports(tenant, exports).await?;
        Ok(())
    }

    /// Áp `input` lên `candidate` rồi kiểm toàn bộ (mọi lỗi vào `problems`).
    fn apply(
        &self,
        candidate: &mut Form,
        input: FormInput,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        if let Some(key) = input.key {
            let key = key.trim().to_owned();
            if !is_valid_form_key(&key) {
                problems.push(FieldError::new(
                    "key",
                    "invalid",
                    "must be lower-case letters and digits in groups joined by `-`, at most {key_max} characters",
                ).with_param("key_max", KEY_MAX));
            }
            candidate.row.key = key;
        }
        if let Some(name) = input.name {
            let name = name.trim().to_owned();
            if name.is_empty()
                || name.chars().count() > NAME_MAX
                || name.chars().any(char::is_control)
            {
                problems.push(
                    FieldError::new(
                        "name",
                        "length",
                        "must be 1 to {name_max} characters, on one line",
                    )
                    .with_param("name_max", NAME_MAX),
                );
            }
            candidate.row.name = name;
        }
        if let Some(status) = input.status {
            candidate.row.status = status.as_str().to_owned();
        }
        if let Some(fields) = input.fields {
            candidate.fields = fields::check_definition(&fields, self.config.max_fields, problems);
        }
        if let Some(origins) = input.allowed_origins {
            if origins.len() > ORIGINS_MAX {
                problems.push(
                    FieldError::new(
                        "allowed_origins",
                        "length",
                        "must have at most {origins_max} origins",
                    )
                    .with_param("origins_max", ORIGINS_MAX),
                );
            }
            let mut clean = Vec::new();
            for (index, origin) in origins.iter().enumerate() {
                match normalize_origin(origin) {
                    Some(origin) if !clean.contains(&origin) => clean.push(origin),
                    Some(_) => {}
                    None => problems.push(FieldError::new(
                        format!("allowed_origins[{index}]"),
                        "invalid",
                        "must be `https://host` or `http://host:port`, without a path",
                    )),
                }
            }
            candidate.allowed_origins = clean;
        }
        if let Some(message) = input.success_message {
            candidate.success_message =
                message.normalized("success_message", MESSAGE_MAX, problems);
        }
        if let Some(emails) = input.notify_emails {
            if emails.len() > NOTIFY_MAX {
                problems.push(
                    FieldError::new(
                        "notify_emails",
                        "length",
                        "must have at most {notify_max} addresses",
                    )
                    .with_param("notify_max", NOTIFY_MAX),
                );
            }
            let mut clean = Vec::new();
            for (index, email) in emails.iter().enumerate() {
                let email = autoxide_kernel::unstable::email::normalize(email);
                if !autoxide_kernel::unstable::email::is_valid(&email) {
                    problems.push(FieldError::new(
                        format!("notify_emails[{index}]"),
                        "email",
                        "must be an email address",
                    ));
                } else if !clean.contains(&email) {
                    clean.push(email);
                }
            }
            candidate.notify_emails = clean;
        }
        if let Some(reply_to) = input.reply_to_field {
            candidate.row.reply_to_field =
                reply_to.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
        }
        // Kiểm cả khi chỉ đổi trường: trường email được chọn có thể vừa bị bỏ.
        if let Some(key) = &candidate.row.reply_to_field
            && !candidate
                .fields
                .iter()
                .any(|field| &field.key == key && field.kind == FieldType::Email)
        {
            problems.push(FieldError::new(
                "reply_to_field",
                "invalid",
                "must be the key of an `email` field of the form",
            ));
        }
        for (name, value, target) in [
            ("ip_limit_per_hour", input.ip_limit_per_hour, &mut candidate.row.ip_limit_per_hour),
            (
                "email_limit_per_hour",
                input.email_limit_per_hour,
                &mut candidate.row.email_limit_per_hour,
            ),
        ] {
            if let Some(value) = value {
                if value.is_some_and(|value| value == 0 || value > LIMIT_MAX) {
                    problems.push(
                        FieldError::new(name, "range", "must be 1 to {limit_max}")
                            .with_param("limit_max", LIMIT_MAX),
                    );
                }
                *target = value.map(|value| to_i32(value.min(LIMIT_MAX))).transpose()?;
            }
        }
        if let Some(days) = input.retention_days {
            if days.is_some_and(|days| days > RETENTION_MAX) {
                problems.push(
                    FieldError::new(
                        "retention_days",
                        "range",
                        "must be 0 (keep) to {retention_max}",
                    )
                    .with_param("retention_max", RETENTION_MAX),
                );
            }
            candidate.row.retention_days =
                days.map(|days| to_i32(days.min(RETENTION_MAX))).transpose()?;
        }
        candidate.row.fields = to_json(&candidate.fields)?;
        candidate.row.allowed_origins = to_json(&candidate.allowed_origins)?;
        candidate.row.success_message = to_json(&candidate.success_message)?;
        candidate.row.notify_emails = to_json(&candidate.notify_emails)?;
        Ok(())
    }
}

/// Ghi ảnh chụp trường của phiên bản hiện hành của `row`.
async fn snapshot(
    transaction: &TenantTx,
    tenant: &TenantContext,
    row: &form::Model,
    now: Timestamp,
) -> Result<(), Error> {
    transaction
        .insert(form_version::Model {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            form_id: row.id,
            version: row.version,
            fields: row.fields.clone(),
            created_at: now,
        })
        .exec()
        .await?;
    Ok(())
}

/// Đã có form khác dùng `key` (trừ form `except`), đọc qua handle `db` của khách (đọc hay transaction ghi).
async fn key_taken<H>(db: &H, key: &str, except: Option<Uuid>) -> Result<bool, Error>
where
    H: Queries,
    autoxide_kernel::db::Tenant: AcceptedBy<H::Access>,
{
    let mut select = db.find::<form::Model>().filter(form::Model::KEY.eq(key.to_owned()));
    if let Some(id) = except {
        select = select.filter(form::Model::ID.ne(id));
    }
    select.exists().await
}

fn key_conflict(key: &str) -> Error {
    Error::conflict("forms.key_taken", "Another form already uses the key `{key}`. Choose another.")
        .with_param("key", key)
}

/// `key` của form: chữ thường và số, nhóm nối bằng `-`, tối đa 50 ký tự (nằm trong URL công
/// khai và trong phạm vi token `forms:<key>`).
pub(crate) fn is_valid_form_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= KEY_MAX
        && key.split('-').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// `scheme://host[:port]` viết thường, không có `/` cuối; `None` nếu không phải origin
/// `http(s)` hợp lệ (có đường dẫn, query, thông tin đăng nhập…).
pub(crate) fn normalize_origin(raw: &str) -> Option<String> {
    let lower = raw.trim().trim_end_matches('/').to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let valid = !rest.is_empty()
        && rest.len() <= 255
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    valid.then_some(lower)
}

/// Đích kiểm quyền của form: nút của nó, form của cả khách là nút gốc.
pub(crate) fn form_target(tenant: &TenantContext, row: &form::Model) -> OrgTarget {
    OrgTarget::new(row.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid), None)
}

/// Tên mặc định của bản sao: "<tên> (copy)", vừa `NAME_MAX` ký tự.
fn copy_name(name: &str) -> String {
    let suffix = " (copy)";
    let keep = NAME_MAX.saturating_sub(suffix.chars().count());
    let base: String = name.chars().take(keep).collect();
    format!("{base}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_va_origin() {
        assert!(is_valid_form_key("contact-us-2"));
        for bad in ["", "Contact", "a--b", "-a", "a_b", &"a".repeat(51)] {
            assert!(!is_valid_form_key(bad), "{bad}");
        }
        assert_eq!(
            normalize_origin("HTTPS://Example.com/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            normalize_origin("http://localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        for bad in ["example.com", "https://example.com/path", "ftp://x", "https://a@b", "null"] {
            assert_eq!(normalize_origin(bad), None, "{bad}");
        }
    }
}
