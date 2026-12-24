//! MCP tools of bulk import: they call exactly the `ImportService` functions REST calls, with the same checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::service::{ImportService, NewImport};
use crate::access::Principal;
use crate::error::{Error, FieldError};
use crate::http::Validate;
use crate::mcp::{PageInput, Tool, language};
use crate::tenancy::TenantContext;

/// A file to import and how.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateImportInput {
    /// Key of the importer, `<module>.<kind>` (see `list_importers`).
    #[validate(length(min = 1, max = 128))]
    importer: String,
    /// `true`: only check the rows and report their errors; nothing is written.
    #[serde(default)]
    dry_run: bool,
    /// The CSV file as text (column names in the first row). Give this, `content_base64` or `file_id`.
    #[serde(default)]
    content: Option<String>,
    /// The file (CSV or `.xlsx`) in base64. Give this, `content` or `file_id`.
    #[serde(default)]
    content_base64: Option<String>,
    /// A file you already uploaded (module `files`), by id. Give this, `content` or `content_base64`.
    #[serde(default)]
    file_id: Option<Uuid>,
    /// `csv` or `xlsx`; found from the content when left out.
    #[serde(default)]
    format: Option<String>,
    /// Name of the file, kept with the import for reference.
    #[serde(default)]
    #[validate(length(max = 255))]
    file_name: Option<String>,
    /// Headers of the file → columns of the importer; without it a header matches the column of the same name.
    #[serde(default)]
    mapping: BTreeMap<String, String>,
}

/// Which import.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportRef {
    /// Id of the import.
    id: Uuid,
}

/// Which import, and which page of its errors.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportErrorsInput {
    /// Id of the import.
    id: Uuid,
    /// Maximum number of errors to return, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    #[serde(default)]
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of errors kept) on the first page.
    #[serde(default)]
    count: Option<bool>,
}

/// Which importer's template.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TemplateInput {
    /// Key of the importer, `<module>.<kind>` (see `list_importers`).
    #[validate(length(min = 1, max = 128))]
    importer: String,
}

/// The CSV template of an importer, as text.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImportTemplate {
    /// The name REST gives the file, e.g. `notes-note.csv`.
    file_name: String,
    /// The CSV: one header line with the columns the importer reads.
    content: String,
}

/// Where the file of `input` is: its bytes, or an uploaded file.
enum Source {
    Bytes(Vec<u8>),
    Upload(Uuid),
}

/// The file of `input`: exactly one of `content`, `content_base64`, `file_id`.
fn source(input: &mut CreateImportInput) -> Result<Source, Error> {
    match (input.content.take(), input.content_base64.take(), input.file_id) {
        (Some(text), None, None) => Ok(Source::Bytes(text.into_bytes())),
        (None, Some(encoded), None) => base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map(Source::Bytes)
            .map_err(|_| {
                Error::validation(vec![FieldError::new(
                    "content_base64",
                    "base64",
                    "is not valid base64",
                )])
            }),
        (None, None, Some(id)) => Ok(Source::Upload(id)),
        _ => Err(Error::validation(vec![FieldError::new(
            "content",
            "one_of",
            "give the file in exactly one of `content`, `content_base64` and `file_id`",
        )])),
    }
}

/// The MCP tools of bulk import.
pub(crate) fn all(service: Arc<ImportService>) -> Vec<Tool> {
    let (importers, create, list, get, cancel, errors) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    let template = service;
    vec![
        Tool::new(
            "list_importers",
            "List the importers you may run (bulk import of CSV / Excel files), by key, with the columns each \
             reads and their types.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let importers = importers.clone();
                async move { importers.importers(&tenant, &principal, &input.natural_page()?).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        // Mẫu là CSV ngắn (một dòng tên cột): trả thẳng dạng chữ, agent điền dòng rồi gửi vào `create_import`.
        Tool::new(
            "download_import_template",
            "Get the CSV template of an importer you may run: one header line with the columns it reads. Fill in \
             rows below it and send the file to `create_import`.",
            move |tenant: TenantContext, principal: Principal, input: TemplateInput| {
                let template = template.clone();
                async move {
                    let content = template.template(&tenant, &principal, &input.importer).await?;
                    let file_name = format!("{}.csv", input.importer.replace('.', "-"));
                    Ok::<_, Error>(ImportTemplate { file_name, content })
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "create_import",
            "Start a bulk import of a CSV file (text in `content`), an .xlsx / CSV file (base64 in \
             `content_base64`) or a file you already uploaded (`file_id`) with an importer; needs the importer's permission. It runs in the background: \
             follow it with `get_import`, then `list_import_errors`. With `dry_run` nothing is written.",
            move |tenant: TenantContext, principal: Principal, mut input: CreateImportInput| {
                let create = create.clone();
                async move {
                    let source = source(&mut input)?;
                    let request = NewImport {
                        importer: input.importer,
                        dry_run: input.dry_run,
                        format: input.format,
                        file_name: input.file_name,
                        mapping: input.mapping,
                    };
                    match source {
                        Source::Upload(id) => {
                            create.create_from_upload(&tenant, &principal, request, id, language()).await
                        }
                        Source::Bytes(bytes) => {
                            let stream: crate::stream::ByteStream = futures_util::stream::once(
                                async move { Ok(bytes::Bytes::from(bytes)) },
                            )
                            .boxed();
                            create.create(&tenant, &principal, request, stream, language()).await
                        }
                    }
                }
            },
        )
        .for_any_signed_in(),
        Tool::new(
            "list_imports",
            "List bulk imports, newest first: your own, or every one of your tenant with `kernel.imports.manage`.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let list = list.clone();
                async move { list.list(&tenant, &principal, &input.page()?, language()).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_import",
            "Get a bulk import: its status and progress (rows read, valid, failed, written).",
            move |tenant: TenantContext, principal: Principal, input: ImportRef| {
                let get = get.clone();
                async move { get.get(&tenant, &principal, input.id, language()).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "cancel_import",
            "Cancel a bulk import that has not ended: it stops before its next batch (rows already written stay).",
            move |tenant: TenantContext, principal: Principal, input: ImportRef| {
                let cancel = cancel.clone();
                async move { cancel.cancel(&tenant, &principal, input.id, language()).await }
            },
        )
        .for_any_signed_in()
        .idempotent(),
        Tool::new(
            "list_import_errors",
            "List the errors of the rows of a bulk import, by row: the row number, the column and what to fix.",
            move |tenant: TenantContext, principal: Principal, input: ImportErrorsInput| {
                let errors = errors.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page()?;
                    errors.errors(&tenant, &principal, input.id, &page, language()).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}
