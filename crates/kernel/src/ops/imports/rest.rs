//! REST handlers of bulk import under `/api/v1/kernel/imports`. They call exactly the `ImportService` functions the
//! MCP tools call.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::service::{ErrorView, ImportService, ImportView, ImporterView, NewImport};
use crate::access::Principal;
use crate::error::{Error, FieldError};
use crate::http::Download;
use crate::http::upload::{Upload, UploadFailure};
use crate::i18n::Language;
use crate::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;

/// What to import (the file is the body).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct CreateImportQuery {
    /// Key of the importer, `<module>.<kind>` (see `GET /kernel/imports/importers`).
    importer: String,
    /// `true`: only check the rows and report their errors; nothing is written.
    #[serde(default)]
    dry_run: bool,
    /// `csv` or `xlsx`; found from the content when left out.
    format: Option<String>,
    /// Name of the file, kept with the import for your reference.
    name: Option<String>,
    /// Import a file you already uploaded (`POST /api/v1/files/uploads`) instead of the body: its id. Send no body
    /// then; the file is read only if you may download it.
    file_id: Option<Uuid>,
    /// JSON object from headers of the file to columns of the importer, e.g. `{"Note title": "title"}`. Without it a
    /// header matches the column of the same name (any letter case).
    mapping: Option<String>,
}

/// The mapping sent as JSON text in a query parameter.
pub(super) fn parse_mapping(raw: Option<&str>) -> Result<BTreeMap<String, String>, Error> {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_str(raw).map_err(|_| {
        Error::validation(vec![FieldError::new(
            "mapping",
            "json",
            "must be a JSON object of text, e.g. {\"Title\": \"title\"}",
        )])
    })
}

/// List the importers you may run.
///
/// Any signed-in caller: the importers of the installed modules whose permission you have, by key, with the columns
/// each reads.
#[utoipa::path(
    get,
    path = "/imports/importers",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_importers",
    security(("bearer" = [])),
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of importers, by key.", body = Page<ImporterView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_importers(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ImporterView>, Error> {
    service.importers(&tenant, &principal, &PageRequest::try_from(page)?).await
}

/// Download the CSV template of an importer.
///
/// Needs the permission of the importer. One header line with the columns it reads; fill in rows below it.
#[utoipa::path(
    get,
    path = "/imports/importers/{key}/template",
    extensions(("x-permissions" = json!([]))),
    operation_id = "download_import_template",
    security(("bearer" = [])),
    params(("key" = String, Path, description = "Key of the importer, `<module>.<kind>`.")),
    responses(
        (status = 200, description = "The template.", body = String, content_type = "text/csv"),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing the permission of the importer (`permission_denied`), the plan of your tenant leaves its module out (`module_not_enabled`), your tenant is read-only (`tenant_read_only`), or the run could not check you again later (`actor_revoked`: you entered from another tenant, or the server has no account module).", body = Problem),
        (status = 404, description = "No installed module offers this importer; code `import_importer_not_found`.", body = Problem),
    )
)]
async fn download_import_template(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
) -> Result<Download, Error> {
    let template = service.template(&tenant, &principal, &key).await?;
    let name = format!("{}.csv", key.replace('.', "-"));
    Ok(Download::new(template.into_bytes(), "text/csv; charset=utf-8", name))
}

/// Start a bulk import.
///
/// Needs the permission of the importer (each row is then checked as the importer's module checks it, e.g. at the
/// row's unit). Send the raw file as the body (not a multipart form): CSV (UTF-8, with or without a BOM, `,` or `;`
/// between cells, column names in the first row) or Excel `.xlsx` (the first sheet). At most
/// `AUTOXIDE_IMPORT_MAX_BYTES` bytes and `AUTOXIDE_IMPORT_MAX_ROWS` rows. Or name a file you already uploaded with
/// `file_id` and send no body. The import runs in the background: follow it
/// with `GET /kernel/imports/{id}`, then read its errors. With `dry_run=true` nothing is written. Retry safely with an
/// `Idempotency-Key` header.
#[utoipa::path(
    post,
    path = "/imports",
    extensions(("x-permissions" = json!([]))),
    operation_id = "create_import",
    security(("bearer" = [])),
    params(CreateImportQuery),
    request_body(
        content = Vec<u8>,
        content_type = "application/octet-stream",
        description = "The content of the CSV or .xlsx file.",
    ),
    responses(
        (status = 201, description = "The import, `queued`.", body = Data<ImportView>),
        (status = 400, description = "The upload was cut off; code `import_upload_interrupted`.", body = Problem),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing the permission of the importer (`permission_denied`), the plan of your tenant leaves its module out (`module_not_enabled`), or your tenant is read-only (`tenant_read_only`).", body = Problem),
        (status = 404, description = "No installed module offers this importer; code `import_importer_not_found`.", body = Problem),
        (status = 409, description = "The import was cancelled while its file was uploading; code `import_cancelled`.", body = Problem),
        (status = 413, description = "The file is too large; code `import_too_large` (or `payload_too_large` when `Content-Length` already says so).", body = Problem),
        (status = 422, description = "A parameter is invalid, the mapping names an unknown column, or the file is empty; see `errors`.", body = Problem),
    )
)]
async fn create_import(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(query): Query<CreateImportQuery>,
    upload: Upload,
) -> Result<Created<ImportView>, Error> {
    let max = service.settings().max_bytes;
    let content = upload.into_stream(move |failure| match failure {
        UploadFailure::TooLarge => Error::new(
            crate::error::ErrorKind::PayloadTooLarge,
            "import_too_large",
            "The file is larger than {max} bytes (`AUTOXIDE_IMPORT_MAX_BYTES`): split it into smaller files.",
        )
        .with_param("max", max),
        _ => Error::bad_request(
            "import_upload_interrupted",
            "The upload was cut off before the whole file arrived. Send it again.",
        ),
    });
    let input = NewImport {
        importer: query.importer,
        dry_run: query.dry_run,
        format: query.format,
        file_name: query.name,
        mapping: parse_mapping(query.mapping.as_deref())?,
    };
    let import = match query.file_id {
        Some(file_id) => {
            service.create_from_upload(&tenant, &principal, input, file_id, language).await?
        }
        None => service.create(&tenant, &principal, input, content, language).await?,
    };
    Ok(Created::new(format!("/kernel/imports/{}", import.id), import))
}

/// List bulk imports.
///
/// Any signed-in caller: your own imports, or every import of your tenant with `kernel.imports.manage`; newest first.
#[utoipa::path(
    get,
    path = "/imports",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_imports",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page of imports.", body = Page<ImportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_imports(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(page): Query<PageQuery>,
) -> Result<Page<ImportView>, Error> {
    service.list(&tenant, &principal, &PageRequest::try_from(page)?, language).await
}

/// Get a bulk import.
///
/// Your own import, or any import of your tenant with `kernel.imports.manage`: its status and progress.
#[utoipa::path(
    get,
    path = "/imports/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_import",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the import.")),
    responses(
        (status = 200, description = "The import.", body = Data<ImportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No import with this id that you may see; code `import_not_found`.", body = Problem),
    )
)]
async fn get_import(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<ImportView>, Error> {
    Ok(Data { data: service.get(&tenant, &principal, id, language).await? })
}

/// Cancel a bulk import.
///
/// Your own import, or any with `kernel.imports.manage`. It stops before its next batch: rows already written stay
/// written. The file is deleted.
#[utoipa::path(
    post,
    path = "/imports/{id}/cancel",
    extensions(("x-permissions" = json!([]))),
    operation_id = "cancel_import",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the import.")),
    responses(
        (status = 200, description = "The import, `cancelled`.", body = Data<ImportView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No import with this id that you may see; code `import_not_found`.", body = Problem),
        (status = 409, description = "The import already ended; code `import_not_cancellable`.", body = Problem),
    )
)]
async fn cancel_import(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<ImportView>, Error> {
    Ok(Data { data: service.cancel(&tenant, &principal, id, language).await? })
}

/// List the row errors of a bulk import.
///
/// Your own import, or any with `kernel.imports.manage`. In row order; at most `AUTOXIDE_IMPORT_MAX_ERRORS` are kept.
/// Each `message` is in the language of `Accept-Language`, whatever the language of the person who imported.
#[utoipa::path(
    get,
    path = "/imports/{id}/errors",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_import_errors",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the import."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of errors, by row.", body = Page<ErrorView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No import with this id that you may see; code `import_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_import_errors(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ErrorView>, Error> {
    service.errors(&tenant, &principal, id, &PageRequest::try_from(page)?, language).await
}

/// Download the row errors of a bulk import as CSV.
///
/// Your own import, or any with `kernel.imports.manage`. Columns `row`, `column`, `code`, `message` (in the
/// language of `Accept-Language`); a cell a spreadsheet would run as a formula starts with `'`.
#[utoipa::path(
    get,
    path = "/imports/{id}/errors/download",
    extensions(("x-permissions" = json!([]))),
    operation_id = "download_import_errors",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the import.")),
    responses(
        (status = 200, description = "The errors.", body = String, content_type = "text/csv"),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 404, description = "No import with this id that you may see; code `import_not_found`.", body = Problem),
    )
)]
async fn download_import_errors(
    State(service): State<Arc<ImportService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Download, Error> {
    let csv = service.errors_csv(&tenant, &principal, id, language).await?;
    Ok(Download::new(
        csv.into_bytes(),
        "text/csv; charset=utf-8",
        format!("import-{id}-errors.csv"),
    ))
}

/// The upload route: declared apart, for its own request body limit.
pub(crate) fn upload_routes(service: Arc<ImportService>) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(create_import)).with_state(service)
}

/// The other routes under `/api/v1/kernel`.
pub(crate) fn routes(service: Arc<ImportService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_importers))
        .routes(routes!(download_import_template))
        .routes(routes!(list_imports))
        .routes(routes!(get_import))
        .routes(routes!(cancel_import))
        .routes(routes!(list_import_errors))
        .routes(routes!(download_import_errors))
        .with_state(service)
}
