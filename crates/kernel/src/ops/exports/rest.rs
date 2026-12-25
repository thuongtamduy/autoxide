//! REST handlers of bulk export under `/api/v1/kernel/exports`. They call exactly the `ExportService` functions the MCP
//! tools call.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::service::{ExportService, Wanted};
use super::views::{ExportView, ExporterView};
use crate::access::Principal;
use crate::error::Error;
use crate::http::{IsHead, NoContent, StreamedDownload, ValidJson, Validate};
use crate::i18n::Language;
use crate::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;

/// What to export.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateExport {
    /// Key of the exporter, `<module>.<kind>` (see `GET /kernel/exports/exporters`).
    #[validate(length(min = 1, max = 128))]
    #[schema(example = "notes.notes")]
    pub(super) exporter: String,
    /// Filters of the exporter (its `filters`), by name: only rows matching all of them are written. One value each (text,
    /// `true` / `false`), or a list where the filter takes `many`. Leave a filter out not to filter by it.
    #[serde(default)]
    #[schema(example = json!({"q": "invoice"}))]
    pub(super) filters: BTreeMap<String, serde_json::Value>,
}

/// List the exporters you may run.
///
/// Any signed-in caller: the exporters of the installed modules whose permission you have, by key, with the columns
/// each writes and the filters it takes.
#[utoipa::path(
    get,
    path = "/exports/exporters",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_exporters",
    security(("bearer" = [])),
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of exporters, by key.", body = Page<ExporterView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_exporters(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ExporterView>, Error> {
    service.exporters(&tenant, &principal, &PageRequest::try_from(page)?).await
}

/// Start a bulk export.
///
/// Needs the permission of the exporter. Writes the rows you may see into a CSV file (UTF-8 with a BOM, `,` between
/// cells, column names in the first row) in the background, at most `AUTOXIDE_EXPORT_MAX_ROWS` rows: follow it with
/// `GET /kernel/exports/{id}`, then download the file. Your permissions are checked again while it runs. A text cell a
/// spreadsheet would run as a formula starts with `'`; bulk import takes it off again. `filters` narrow the file and never
/// widen it: a unit you may not see gives no row. Retry safely with an `Idempotency-Key` header.
#[utoipa::path(
    post,
    path = "/exports",
    extensions(("x-permissions" = json!([]))),
    operation_id = "create_export",
    security(("bearer" = [])),
    request_body = CreateExport,
    responses(
        (status = 201, description = "The export, `queued`.", body = Data<ExportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing the permission of the exporter (`permission_denied`), the plan of your tenant leaves its module out (`module_not_enabled`), or the run could not check you again later (`actor_revoked`: you entered from another tenant, or the server has no account module).", body = Problem),
        (status = 404, description = "No installed module offers this exporter; code `export_exporter_not_found`.", body = Problem),
        (status = 409, description = "You already have three exports queued or running; code `export_too_many_open`.", body = Problem),
        (status = 422, description = "The body is invalid, or a filter is unknown or has a wrong value (`filters.<name>`); every problem in `errors`.", body = Problem),
        (status = 503, description = "The server has no file storage; code `kernel.export_storage_unavailable`.", body = Problem),
    )
)]
async fn create_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<CreateExport>,
) -> Result<Created<ExportView>, Error> {
    let export = service.create(&tenant, &principal, &input, language).await?;
    Ok(Created::new(format!("/kernel/exports/{}", export.id), export))
}

/// List bulk exports.
///
/// Any signed-in caller: your own exports, or every export of your tenant with `kernel.exports.manage`; newest first.
#[utoipa::path(
    get,
    path = "/exports",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_exports",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page of exports.", body = Page<ExportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_exports(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(page): Query<PageQuery>,
) -> Result<Page<ExportView>, Error> {
    service.list(&tenant, &principal, &PageRequest::try_from(page)?, language).await
}

/// Get a bulk export.
///
/// Your own export, or any export of your tenant with `kernel.exports.manage`: its status and progress.
#[utoipa::path(
    get,
    path = "/exports/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_export",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The export.", body = Data<ExportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No export with this id that you may see; code `export_not_found`.", body = Problem),
    )
)]
async fn get_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<ExportView>, Error> {
    Ok(Data { data: service.get(&tenant, &principal, id, language).await? })
}

/// Download the file of a bulk export.
///
/// Only the person who started the export, with the permission of the exporter, while they still see everything they saw
/// when the file was made. Each download is recorded in the audit log.
#[utoipa::path(
    get,
    path = "/exports/{id}/download",
    extensions(("x-permissions" = json!([]))),
    operation_id = "download_export",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The file.", body = String, content_type = "text/csv"),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Someone else started the export (`export_not_yours`), you no longer have the permission of the exporter (`permission_denied`), what you may see is narrower than when the file was made (`export_access_narrowed`: start the export again), the plan of your tenant leaves the module out (`module_not_enabled`), or you entered from another tenant (`actor_revoked`).", body = Problem),
        (status = 404, description = "No export with this id that you may see (`export_not_found`), or its exporter is no longer installed (`export_exporter_not_found`).", body = Problem),
        (status = 409, description = "The export has no file: it is still running, or failed; code `export_not_ready`.", body = Problem),
        (status = 410, description = "The file is no longer kept; code `export_expired`.", body = Problem),
        (status = 503, description = "The server has no file storage; code `kernel.export_storage_unavailable`.", body = Problem),
    )
)]
async fn download_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    IsHead(head): IsHead,
    Path(id): Path<Uuid>,
) -> Result<StreamedDownload, Error> {
    const TYPE: &str = "text/csv; charset=utf-8";
    let wanted = if head { Wanted::Headers } else { Wanted::Content };
    let export = service.download(&tenant, &principal, id, wanted).await?;
    let size = export.file.size;
    let answer = if head {
        StreamedDownload::headers_only(TYPE, export.name)
    } else {
        StreamedDownload::new(export.file.content, TYPE, export.name)
    };
    // File có thể chứa dữ liệu cá nhân: không proxy hay trình duyệt nào giữ lại bản sao.
    Ok(answer.length(size).cache_control("private, no-store"))
}

/// Delete a bulk export.
///
/// Your own export, or any with `kernel.exports.manage`: its file is deleted now instead of at `expires_at`, and an
/// export still running stops. An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    delete,
    path = "/exports/{id}",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!([]))),
    operation_id = "delete_export",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No export with this id that you may see; code `export_not_found`.", body = Problem),
    )
)]
async fn delete_export(
    State(service): State<Arc<ExportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// The routes under `/api/v1/kernel`.
pub(crate) fn routes(service: Arc<ExportService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_exporters))
        .routes(routes!(list_exports, create_export))
        .routes(routes!(get_export, delete_export))
        .routes(routes!(download_export))
        .with_state(service)
}
