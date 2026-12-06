//! Endpoint xuất CSV lớn bằng job (`submissions/exports.rs`): yêu cầu một bản xuất, xem trạng
//! thái và lấy link tải, tải file qua link ký (không cần đăng nhập).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Params, Path, Query, Schema, State, endpoint};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::http::{NoStore, StreamedDownload};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::choice;
use super::inbox::STATUSES;
use crate::service::FormsService;
use crate::submissions::exports::{ExportState, ExportView};
use crate::submissions::inbox::SubmissionStatus;

/// What to export. The body may be omitted.
#[derive(Debug, Default, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateExportRequest {
    /// `new`, `read`, `archived` or `spam`; omitted: every status but `spam`.
    #[schema(value_type = Option<SubmissionStatus>)]
    pub status: Option<String>,
    /// Only these submissions: 1 to 200 submission ids (e.g. the rows picked in a list); ids of
    /// another form's submissions are left out. Picked submissions are exported whatever their
    /// status, `spam` too, unless `status` is also given. Omitted: every submission of the form.
    #[schema(value_type = Option<Vec<Uuid>>)]
    pub ids: Option<Vec<String>>,
}

/// Tối đa số bài chọn trong một lần xuất theo `ids`.
const MAX_PICKED: usize = 200;

/// `ids` của bản xuất: mã bài gửi, bỏ trùng; sai dạng, rỗng hay quá nhiều thì thêm lỗi.
fn picked_ids(raw: Option<&[String]>, problems: &mut Vec<FieldError>) -> Vec<Uuid> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for part in raw {
        match part.trim().parse::<Uuid>() {
            Ok(id) if !ids.contains(&id) => ids.push(id),
            Ok(_) => {}
            Err(_) => {
                problems.push(FieldError::new("ids", "invalid", "must be submission ids"));
                return Vec::new();
            }
        }
    }
    if ids.is_empty() || ids.len() > MAX_PICKED {
        problems.push(
            FieldError::new(
                "ids",
                "length",
                "must hold 1 to {max} ids; leave it out to export every submission",
            )
            .with_param("max", MAX_PICKED),
        );
    }
    ids
}

/// A CSV export made in the background.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct ExportResponse {
    pub id: Uuid,
    pub form_id: Uuid,
    /// `pending` and `running` until the file is written; then `ready` or `failed`.
    pub state: ExportState,
    /// The `status` the export was asked for; `null`: every status but `spam`.
    pub status: Option<SubmissionStatus>,
    /// Rows in the file (without the header line), once `ready`.
    pub row_count: Option<i64>,
    /// Size of the file in bytes, once `ready`.
    pub size: Option<i64>,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    /// When the file is deleted (`AUTOXIDE_FORMS_EXPORT_KEEP_HOURS` after it was finished).
    pub expires_at: Option<Timestamp>,
    /// Link to the file, only while `ready`: it needs no sign-in, so it can be opened in a
    /// browser, and it works until `download_expires_at`. An absolute URL when
    /// `AUTOXIDE_HTTP_PUBLIC_URL` is set, otherwise a path on this API. Get the export again
    /// for a fresh link.
    pub download_url: Option<String>,
    pub download_expires_at: Option<Timestamp>,
}

impl From<ExportView> for ExportResponse {
    fn from(view: ExportView) -> Self {
        let (download_url, download_expires_at) = view.download.unzip();
        ExportResponse {
            id: view.row.id,
            form_id: view.row.form_id,
            state: view.state,
            status: view.row.status_filter.as_deref().and_then(SubmissionStatus::parse),
            row_count: view.row.row_count,
            size: view.row.size,
            created_at: view.row.created_at,
            finished_at: view.row.finished_at,
            expires_at: view.row.expires_at,
            download_url,
            download_expires_at,
        }
    }
}

/// Export the submissions of a form as CSV, in the background.
///
/// Requires `forms.export` and `forms.read_personal` (the file carries every answer). The file is written by a
/// background job, then
/// `GET /api/v1/forms/exports/{export_id}` (the `Location` of the answer) gives a download link.
/// One row per submission, oldest first; columns `id`, `created_at`, `status`, `form_version`,
/// `locale`, `email`, `page_url`, `referrer`, then one column per field key (current fields
/// first, then fields only older versions had). UTF-8 with a byte order mark, CRLF line ends,
/// every cell quoted. Cells starting with `=`, `+`, `-`, `@`, tab or carriage return get a
/// leading `'` so spreadsheets do not run them as formulas. Export picked submissions with
/// `ids`. One export per form at a time. The file holds personal data and is deleted after
/// `AUTOXIDE_FORMS_EXPORT_KEEP_HOURS`, or as soon as submissions of the form are deleted by
/// email or the form is deleted.
#[endpoint(
    post,
    path = "/{id}/submissions/exports",
    permission = "forms.export",
    operation_id = "create_form_submissions_export",
    params(("id" = Uuid, Path, description = "Id of the form.")),
    request_body(content = CreateExportRequest, description = "Optional; may be omitted."),
    responses(
        (status = 201, description = "Asked for; the job writes the file shortly.", body = Data<ExportResponse>, headers(("Location" = String, description = "Address of the export."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `forms.export` or `forms.read_personal`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No form has this id; code `forms.not_found`.", body = Problem),
        (status = 409, description = "The form already has an export that is not finished; code `forms.export_in_progress` (its id is in the message; follow it with `GET /api/v1/forms/exports/{export_id}`).", body = Problem),
        (status = 422, description = "`status` or `ids` is invalid; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn create_export(
    State(service): State<Arc<FormsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> Result<Created<ExportResponse>, Error> {
    // Thân không bắt buộc: rỗng thì mọi trạng thái trừ `spam`.
    let input: CreateExportRequest = if body.iter().all(u8::is_ascii_whitespace) {
        CreateExportRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|error| {
            Error::validation(vec![
                FieldError::new("body", "invalid", "is not valid: {reason}")
                    .with_param("reason", error),
            ])
        })?
    };
    let mut problems = Vec::new();
    let status = choice(input.status.as_deref(), "status", STATUSES, &mut problems);
    let ids = picked_ids(input.ids.as_deref(), &mut problems);
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    let view = service.request_export(&tenant, &principal, id, status, &ids).await?;
    Ok(Created::new(format!("/forms/exports/{}", view.row.id), view.into()))
}

/// Get a CSV export made in the background.
///
/// Requires `forms.export` and `forms.read_personal`. While `pending` or `running`, ask again in a few seconds.
/// Once `ready`, `download_url` is a fresh link to the file each time you ask; handing it out is recorded in the
/// audit log.
#[endpoint(
    get,
    path = "/exports/{export_id}",
    permission = "forms.export",
    operation_id = "get_form_submissions_export",
    params(("export_id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The export.", body = Data<ExportResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `forms.export` or `forms.read_personal`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No export has this id, or it was deleted; code `forms.export_not_found`.", body = Problem),
    )
)]
pub(crate) async fn get_export(
    State(service): State<Arc<FormsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(export_id): Path<Uuid>,
) -> Result<Data<ExportResponse>, Error> {
    Ok(Data { data: service.get_export(&tenant, &principal, export_id).await?.into() })
}

/// The signature of a download link.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DownloadQuery {
    /// When the link stops working, in seconds since 1970 (UTC).
    pub expires: i64,
    /// Signature of the link.
    pub signature: String,
}

/// Download the file of a CSV export.
///
/// No sign-in: the link from `download_url` carries its own signature and expiry, so it can be
/// opened in a browser. Do not share it: anyone with the link can download the file until it
/// expires.
#[endpoint(
    get,
    path = "/exports/{export_id}/file",
    public,
    operation_id = "download_form_submissions_export",
    params(("export_id" = Uuid, Path, description = "Id of the export."), DownloadQuery),
    responses(
        (status = 200, description = "The CSV file.", body = String, content_type = "text/csv", headers(("Content-Disposition" = String, description = "`attachment` with the file name `<key>-submissions.csv`."))),
        (status = 422, description = "`expires` or `signature` is missing or not well formed; code `validation_failed`, the field in `errors`.", body = Problem),
        (status = 403, description = "The link is wrong or has expired; code `forms.export_link_invalid`. Get a new one from `GET /api/v1/forms/exports/{export_id}`.", body = Problem),
        (status = 404, description = "The export or its file was deleted; code `forms.export_not_found`.", body = Problem),
    )
)]
pub(crate) async fn download_export(
    State(service): State<Arc<FormsService>>,
    tenant: TenantContext,
    Path(export_id): Path<Uuid>,
    Query(query): Query<DownloadQuery>,
) -> Result<NoStore<StreamedDownload>, Error> {
    let (name, file) =
        service.download_export(&tenant, export_id, query.expires, &query.signature).await?;
    let size = file.size;
    Ok(NoStore(StreamedDownload::new(file.content, "text/csv; charset=utf-8", name).length(size)))
}
