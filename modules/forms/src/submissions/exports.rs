//! Xuất CSV bằng job (đặc tả 32 B3) — cách xuất duy nhất của bài gửi: không giữ cả file trong bộ
//! nhớ, không giữ request lâu.
//!
//! 1. `POST /{id}/submissions/exports` (lọc `status`, hay chọn từng bài bằng `ids`) ghi một dòng
//!    `forms_exports` (`pending`) và xếp job
//!    `forms.export_submissions` trong CÙNG transaction, trả 201 ngay. Mỗi form chỉ một bản đang
//!    chạy: transaction khoá dòng form trước khi xét, nên hai yêu cầu cùng lúc thì một bên nhận
//!    409 `forms.export_in_progress` (cả hai database).
//! 2. Job đọc bài theo trang 200 và ghi theo luồng vào nơi lưu chung (`dyn Storage`, khoá
//!    `forms/exports/<id>.csv`) bằng `csv::line`. Xong thì `ready` kèm số dòng, số byte, hạn giữ, và event
//!    `forms.submissions_exported`. Lỗi thì `failed` (không thử lại: người dùng yêu cầu bản
//!    mới). Job chạy lại sau khi đã xong thì không làm gì.
//! 3. `GET /exports/{id}` cho trạng thái và, khi `ready`, link tải ký HMAC-SHA256 (khoá
//!    `SecretKey::derive("forms.export_download")`, trên ID và hạn dùng) sống
//!    `AUTOXIDE_FORMS_EXPORT_LINK_MINUTES` — dán vào trình duyệt được, không cần đăng nhập.
//! 4. Job dọn dẹp hằng ngày xoá file và dòng quá `expires_at`
//!    (`AUTOXIDE_FORMS_EXPORT_KEEP_HOURS`); xoá theo email và xoá form xoá luôn file xuất của
//!    form đó — file chứa dữ liệu cá nhân.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::storage::{ByteStream, Storage as _, StoredFile};
use autoxide_kernel::tenancy::TenantContext;
use bytes::Bytes;
use futures_util::StreamExt as _;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::entity::{export, form};
use crate::events;
use crate::permissions::FORMS_EXPORT;
use crate::service::{FormsService, form_not_found, now};
use crate::submissions::inbox::{ExportColumns, SubmissionStatus, export_file_name};
use autoxide_kernel::csv;

/// Loại job ghi file xuất.
pub(crate) const EXPORT: &str = "forms.export_submissions";

/// Nhãn của khoá ký link tải (dẫn từ khoá gốc của chương trình).
const LINK_KEY: &str = "forms.export_download";

type HmacSha256 = Hmac<Sha256>;

/// Payload của job: chỉ ID, không có dữ liệu cá nhân.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ExportJob {
    pub export_id: Uuid,
    /// Chỉ các bài này (tham số `ids`); rỗng: mọi bài theo `status_filter` của bản xuất. Nằm
    /// trong payload chứ không trong bảng: chỉ job cần nó.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<Uuid>,
}

impl Job for ExportJob {
    const KIND: &'static str = EXPORT;
}

/// Where an export is: `pending` (asked for, waiting for the job), `running` (the file is being
/// written), `ready` (get `download_url`) or `failed` (ask for a new one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportState {
    Pending,
    Running,
    Ready,
    Failed,
}

impl ExportState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ExportState::Pending => "pending",
            ExportState::Running => "running",
            ExportState::Ready => "ready",
            ExportState::Failed => "failed",
        }
    }

    fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "pending" => Ok(ExportState::Pending),
            "running" => Ok(ExportState::Running),
            "ready" => Ok(ExportState::Ready),
            "failed" => Ok(ExportState::Failed),
            other => Err(Error::internal(format!("unknown export state `{other}`"))),
        }
    }
}

/// Một bản xuất, kèm link tải khi đã sẵn sàng.
#[derive(Debug, Clone)]
pub(crate) struct ExportView {
    pub row: export::Model,
    pub state: ExportState,
    /// Link tải và lúc nó hết hạn (chỉ khi `ready`, file chưa hết hạn giữ).
    pub download: Option<(String, Timestamp)>,
}

/// Bộ chạy job `forms.export_submissions`.
pub(crate) struct Exporter(pub Arc<FormsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Exporter {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a forms export job must belong to a tenant"))?;
        let job: ExportJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        FormsService::run_export(&self.0, tenant, job.export_id, &job.ids).await
    }
}

impl FormsService {
    /// Yêu cầu xuất bài của form `form_id` qua job. Cần `forms.export`. `ids` không rỗng: chỉ
    /// các bài đó (bài của form khác bị bỏ qua), mọi trạng thái kể cả `spam` trừ khi có thêm
    /// `status`. Form đang có bản xuất chưa xong: `forms.export_in_progress`.
    pub(crate) async fn request_export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        form_id: Uuid,
        status: Option<SubmissionStatus>,
        ids: &[Uuid],
    ) -> Result<ExportView, Error> {
        principal.require(&FORMS_EXPORT)?;
        // Bản CSV mang câu trả lời đầy đủ (dữ liệu nhạy cảm, bước 54 P8): cần cả `forms.read_personal`; event yêu cầu
        // xuất là dấu vết audit của lần đọc này.
        principal.require(&crate::permissions::FORMS_READ_PERSONAL)?;
        self.check_form_id(tenant, principal, &FORMS_EXPORT, form_id).await?;
        self.check_form_id(tenant, principal, &crate::permissions::FORMS_READ_PERSONAL, form_id)
            .await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng form tới hết transaction: hai yêu cầu cùng lúc cho một form xét lần lượt,
        // bên sau thấy bản của bên trước (Postgres chờ khoá; SQLite chỉ một bên ghi).
        if transaction
            .find::<form::Model>()
            .for_update()
            .filter(form::Model::ID.eq(form_id))
            .one()
            .await?
            .is_none()
        {
            return Err(form_not_found());
        }
        let running = transaction
            .find::<export::Model>()
            .filter(export::Model::FORM_ID.eq(form_id))
            .filter(export::Model::STATE.is_in([
                ExportState::Pending.as_str().to_owned(),
                ExportState::Running.as_str().to_owned(),
            ]))
            .one()
            .await?;
        if let Some(running) = running {
            return Err(in_progress(running.id));
        }
        let row = export::Model {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            form_id,
            requested_by: Some(principal.user_id()),
            status_filter: status.map(|status| status.as_str().to_owned()),
            state: ExportState::Pending.as_str().to_owned(),
            row_count: None,
            size: None,
            storage_key: None,
            created_at: now(),
            finished_at: None,
            expires_at: None,
        };
        transaction.insert(row.clone()).exec().await?;
        let job_id = self
            .jobs
            .enqueue(
                &transaction,
                tenant,
                &ExportJob { export_id: row.id, ids: ids.to_vec() },
                EnqueueOptions::default(),
            )
            .await?;
        // Hiện trong `GET /kernel/jobs` của người yêu cầu (bước 51 P15).
        if let Some(job_id) = job_id {
            autoxide_kernel::job::runs::track(
                &transaction,
                tenant,
                "forms",
                job_id,
                "forms.export",
                "CSV export of form submissions",
                Some(principal.user_id()),
                None,
            )
            .await?;
        }
        transaction.commit().await?;
        tracing::info!(form_id = %form_id, export_id = %row.id, "forms export requested");
        self.view(tenant, row).await
    }

    /// Bản xuất `id`. Cần `forms.export`.
    pub(crate) async fn get_export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ExportView, Error> {
        principal.require(&FORMS_EXPORT)?;
        // Link tải mở CSV đầy đủ câu trả lời (dữ liệu nhạy cảm, bước 54 P8): cần `forms.read_personal`, và mỗi lần cấp
        // link có sẵn được ghi audit.
        principal.require(&crate::permissions::FORMS_READ_PERSONAL)?;
        let row = tenant
            .db()
            .read()
            .find::<export::Model>()
            .filter(export::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(export_not_found)?;
        for permission in [&FORMS_EXPORT, &crate::permissions::FORMS_READ_PERSONAL] {
            self.check_form_id(tenant, principal, permission, row.form_id).await.map_err(
                |error| {
                    if error.code() == "forms.not_found" { export_not_found() } else { error }
                },
            )?;
        }
        let view = self.view(tenant, row).await?;
        if view.download.is_some() {
            self.sensitive
                .record(tenant, principal, "forms", "forms.export", &[id], &["data", "email"])
                .await?;
        }
        Ok(view)
    }

    async fn view(&self, tenant: &TenantContext, row: export::Model) -> Result<ExportView, Error> {
        let state = ExportState::parse(&row.state)?;
        let download = match (state, row.expires_at) {
            (ExportState::Ready, Some(kept)) if kept > now() => {
                let minutes = i64::from(self.config.export_link_minutes);
                // Link không sống lâu hơn file.
                let expires = (now() + Duration::from_mins(minutes)).min(kept);
                let signature = self.signature(tenant, row.id, expires.as_unix_seconds()).await?;
                let path = format!(
                    "/api/v1/forms/exports/{}/file?expires={}&signature={signature}",
                    row.id,
                    expires.as_unix_seconds()
                );
                // Có `AUTOXIDE_HTTP_PUBLIC_URL` thì link tuyệt đối; không thì đường dẫn trên API.
                Some((self.public_url.link(&path).unwrap_or(path), expires))
            }
            _ => None,
        };
        Ok(ExportView { row, state, download })
    }

    /// Chữ ký (hex) của link tải bản xuất `id` hết hạn lúc `expires` (giây Unix).
    pub(crate) async fn signature(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        expires: i64,
    ) -> Result<String, Error> {
        let mac = self.link_mac(tenant, id, expires).await?;
        Ok(mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    async fn link_mac(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        expires: i64,
    ) -> Result<HmacSha256, Error> {
        // Khoá riêng mỗi khách: link ký cho khách này không mở được ở khách khác.
        let key = self.secret.derive_for(tenant.id(), LINK_KEY).await?;
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&key)
            .map_err(|error| Error::internal(format!("hmac: {error}")))?;
        mac.update(id.as_bytes());
        mac.update(&expires.to_be_bytes());
        Ok(mac)
    }

    /// File của bản xuất `id`, qua link ký (không cần đăng nhập): tên file và nội dung. Link
    /// sai hay hết hạn: `forms.export_link_invalid`; file đã bị xoá: `forms.export_not_found`.
    pub(crate) async fn download_export(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        expires: i64,
        signature: &str,
    ) -> Result<(String, StoredFile), Error> {
        let signature = hex(signature).ok_or_else(link_invalid)?;
        // `verify_slice` so sánh trong thời gian không đổi: không lộ dần chữ ký đúng.
        self.link_mac(tenant, id, expires)
            .await?
            .verify_slice(&signature)
            .map_err(|_| link_invalid())?;
        if expires < now().as_unix_seconds() {
            return Err(link_invalid());
        }
        let row = tenant
            .db()
            .read()
            .find::<export::Model>()
            .filter(export::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(export_not_found)?;
        let key = row.storage_key.as_deref().ok_or_else(export_not_found)?;
        if row.state != ExportState::Ready.as_str() {
            return Err(export_not_found());
        }
        let file = self.store(tenant).get(key).await?.ok_or_else(export_not_found)?;
        let name = match self.find_form(tenant, row.form_id).await {
            Ok(form) => export_file_name(&form),
            Err(_) => format!("{}-submissions.csv", row.form_id),
        };
        Ok((name, file))
    }

    /// Chạy job xuất `id` (chỉ các bài `ids` nếu không rỗng): ghi file, đổi trạng thái. Chạy lại
    /// khi đã xong thì không làm gì.
    pub(crate) async fn run_export(
        service: &Arc<FormsService>,
        tenant: &TenantContext,
        id: Uuid,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read()
            .find::<export::Model>()
            .filter(export::Model::ID.eq(id))
            .one()
            .await?
        else {
            // Bản xuất đã bị xoá (form bị xoá, xoá theo email) trước khi job chạy.
            return Ok(());
        };
        if matches!(ExportState::parse(&row.state)?, ExportState::Ready | ExportState::Failed) {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        let marked = transaction
            .update::<export::Model>()
            .set(export::Model::STATE, ExportState::Running.as_str().to_owned())
            .filter(export::Model::ID.eq(row.id))
            .exec()
            .await?;
        if marked == 0 {
            // Bản xuất vừa bị xoá giữa lúc đọc và lúc đánh dấu: không còn gì để làm.
            transaction.rollback().await?;
            return Ok(());
        }
        transaction.commit().await?;
        let result = Self::write_export(service, tenant, &row, ids).await;
        Self::finish_export(service, tenant, &row, result).await
    }

    /// Ghi kết quả của job xuất `row`: trạng thái cuối, và event `forms.submissions_exported` khi
    /// file đã ghi. Bản xuất bị xoá trong lúc ghi file (xoá form, xoá dữ liệu theo email) thì huỷ
    /// transaction — không event, không báo thành công — và xoá luôn file vừa ghi: nó có thể chứa
    /// bài vừa bị xoá theo email.
    pub(crate) async fn finish_export(
        service: &Arc<FormsService>,
        tenant: &TenantContext,
        row: &export::Model,
        result: Result<(u64, u64, String), Error>,
    ) -> Result<(), Error> {
        let finished = now();
        let keep = Duration::from_hours(i64::from(service.config.export_keep_hours));
        let transaction = tenant.db().begin_write().await?;
        let mut done = row.clone();
        done.finished_at = Some(finished);
        done.expires_at = Some(finished + keep);
        match &result {
            Ok((count, size, key)) => {
                done.state = ExportState::Ready.as_str().to_owned();
                done.row_count = Some(i64::try_from(*count).map_err(Error::internal)?);
                done.size = Some(i64::try_from(*size).map_err(Error::internal)?);
                done.storage_key = Some(key.clone());
                // Đơn vị của form cho event (luật tự động hoá của nút con). Form đã bị xoá thì `null`.
                let org_id = transaction
                    .find::<form::Model>()
                    .filter(form::Model::ID.eq(row.form_id))
                    .one()
                    .await?
                    .and_then(|form| form.org_id);
                let change = events::SubmissionsExported {
                    after: events::ReadyExport { export_id: row.id, org_id, row_count: *count },
                };
                let actor = row.requested_by.map_or_else(Actor::system, Actor::user);
                service
                    .outbox
                    .record(&transaction, tenant, actor, events::form_subject(row.form_id), &change)
                    .await?;
            }
            Err(error) => {
                tracing::warn!(export_id = %row.id, error = %error, "forms export failed");
                done.state = ExportState::Failed.as_str().to_owned();
            }
        }
        let updated = transaction
            .update::<export::Model>()
            .set(export::Model::STATE, done.state.clone())
            .set(export::Model::ROW_COUNT, done.row_count)
            .set(export::Model::SIZE, done.size)
            .set(export::Model::STORAGE_KEY, done.storage_key.clone())
            .set(export::Model::FINISHED_AT, done.finished_at)
            .set(export::Model::EXPIRES_AT, done.expires_at)
            .filter(export::Model::ID.eq(row.id))
            .exec()
            .await?;
        if updated == 0 {
            transaction.rollback().await?;
            if let Ok((_, _, key)) = &result {
                service.store(tenant).delete(key).await?;
            }
            tracing::info!(export_id = %row.id, "forms export removed while it ran; file deleted");
            return Ok(());
        }
        transaction.commit().await?;
        if let Ok((count, size, _)) = result {
            tracing::info!(export_id = %row.id, rows = count, bytes = size, "forms export ready");
        }
        Ok(())
    }

    /// Ghi file của bản xuất `row` theo luồng: (số dòng, số byte, khoá).
    async fn write_export(
        service: &Arc<FormsService>,
        tenant: &TenantContext,
        row: &export::Model,
        ids: &[Uuid],
    ) -> Result<(u64, u64, String), Error> {
        let form = service.find_form(tenant, row.form_id).await?;
        let columns = service.export_columns(tenant, &form).await?;
        let status = row.status_filter.as_deref().and_then(SubmissionStatus::parse);
        let count = Arc::new(AtomicU64::new(0));
        let selection = Selection { form_id: row.form_id, status, ids: ids.to_vec() };
        let stream = lines(service.clone(), tenant.clone(), selection, columns, count.clone());
        let key = storage_key(row.id);
        // Chạy lại sau lần hỏng giữa chừng: ghi đè cùng khoá.
        let size = service.store(tenant).put(&key, stream).await?;
        Ok((count.load(Ordering::SeqCst), size, key))
    }

    /// Xoá các bản xuất `rows`: file trước, dòng sau; xoá file lỗi thì để dòng lại cho lần dọn
    /// sau. Trả số bản đã xoá.
    pub(crate) async fn purge_exports(
        &self,
        tenant: &TenantContext,
        rows: Vec<export::Model>,
    ) -> Result<u64, Error> {
        purge_exports(&self.storage, tenant, rows).await
    }

    /// Mọi bản xuất của các form `form_ids`.
    pub(crate) async fn exports_of(
        &self,
        tenant: &TenantContext,
        form_ids: Vec<Uuid>,
    ) -> Result<Vec<export::Model>, Error> {
        tenant
            .db()
            .read()
            .find::<export::Model>()
            .filter(export::Model::FORM_ID.is_in(form_ids))
            .order_asc(export::Model::ID)
            .all()
            .await
    }
}

/// Xoá các bản xuất `rows` của khách `tenant` trong `storage`: file trước, dòng sau; xoá file lỗi thì để dòng lại
/// cho lần dọn sau. Trả số bản đã xoá. Dùng chung cho module bật và phần "nghỉ" (job dọn theo hạn).
pub(crate) async fn purge_exports(
    storage: &Arc<dyn autoxide_kernel::storage::Storage>,
    tenant: &TenantContext,
    rows: Vec<export::Model>,
) -> Result<u64, Error> {
    let store = autoxide_kernel::storage::TenantStorage::new(storage.clone(), tenant);
    let mut purged = 0;
    for row in rows {
        if let Some(key) = &row.storage_key
            && let Err(error) = store.delete(key).await
        {
            tracing::warn!(export_id = %row.id, error = %error, "forms export file not deleted");
            continue;
        }
        let transaction = tenant.db().begin_write().await?;
        purged += transaction
            .delete::<export::Model>()
            .filter(export::Model::ID.eq(row.id))
            .exec()
            .await?;
        transaction.commit().await?;
    }
    Ok(purged)
}

/// Bản xuất của khách `tenant` quá hạn giữ lúc `now`.
pub(crate) async fn expired_exports(
    tenant: &TenantContext,
    now: Timestamp,
) -> Result<Vec<export::Model>, Error> {
    tenant
        .db()
        .read()
        .find::<export::Model>()
        .filter(export::Model::EXPIRES_AT.lt(Some(now)))
        .order_asc(export::Model::ID)
        .all()
        .await
}

/// Khoá ở nơi lưu của file xuất `id`.
pub(crate) fn storage_key(id: Uuid) -> String {
    format!("forms/exports/{id}.csv")
}

/// Bài nào vào file: của form `form_id`, theo `status`, chỉ các bài `ids` nếu không rỗng.
struct Selection {
    form_id: Uuid,
    status: Option<SubmissionStatus>,
    ids: Vec<Uuid>,
}

/// Trạng thái của luồng ghi file: tiêu đề, rồi từng trang.
enum Next {
    Header(Vec<String>),
    Page(Option<Uuid>),
    Done,
}

/// Nội dung file dưới dạng luồng: mỗi khúc là tiêu đề hay một trang bài. Không bao giờ giữ cả
/// file trong bộ nhớ.
fn lines(
    service: Arc<FormsService>,
    tenant: TenantContext,
    selection: Selection,
    columns: ExportColumns,
    count: Arc<AtomicU64>,
) -> ByteStream {
    let ExportColumns { header, keys } = columns;
    let selection = Arc::new(selection);
    // `try_unfold`: mỗi lần được đọc, tính khúc tiếp theo từ trạng thái và trả trạng thái mới.
    // Trạng thái sở hữu mọi thứ nó cần (`Arc` của service, các khoá), nên luồng sống độc lập
    // với hàm đã tạo ra nó — điều `Storage::put` đòi (`'static`).
    futures_util::stream::try_unfold(Next::Header(header), move |next| {
        let service = service.clone();
        let tenant = tenant.clone();
        let keys = keys.clone();
        let count = count.clone();
        let selection = selection.clone();
        async move {
            match next {
                Next::Done => Ok(None),
                Next::Header(header) => {
                    let chunk = format!("{}{}", csv::BOM, csv::line(&header));
                    Ok(Some((Bytes::from(chunk), Next::Page(None))))
                }
                Next::Page(after) => {
                    let (rows, cursor) = service
                        .export_page(
                            &tenant,
                            selection.form_id,
                            selection.status,
                            &selection.ids,
                            &keys,
                            after,
                        )
                        .await?;
                    count.fetch_add(rows.len() as u64, Ordering::SeqCst);
                    let chunk: String = rows.iter().map(|row| csv::line(row)).collect();
                    let next = cursor.map_or(Next::Done, |cursor| Next::Page(Some(cursor)));
                    Ok(Some((Bytes::from(chunk), next)))
                }
            }
        }
    })
    .boxed()
}

/// Byte của chuỗi hex; sai dạng thì `None`.
fn hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

pub(crate) fn export_not_found() -> Error {
    Error::not_found("forms.export_not_found", "No export has this id, or it was deleted.")
}

fn in_progress(id: Uuid) -> Error {
    Error::conflict(
        "forms.export_in_progress",
        "This form already has an export that is not finished: `{export_id}`. Wait for it before asking for another.",
    )
    .with_param("export_id", id)
}

fn link_invalid() -> Error {
    Error::forbidden(
        "forms.export_link_invalid",
        "This download link is wrong or has expired; get a new one from \
         `GET /api/v1/forms/exports/<export id>`.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_hex() {
        assert_eq!(hex("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(hex("0"), None);
        assert_eq!(hex("zz"), None);
        assert_eq!(hex("é0"), None);
    }
}
