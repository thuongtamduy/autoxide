//! MCP tools of bulk import: they call exactly the `ImportService` functions REST calls, with the same checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;
use futures_util::StreamExt as _;
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::service::{ImportService, NewImport};
use crate::access::Principal;
use crate::error::{Error, FieldError};
use crate::http::Validate;
use crate::mcp::{PageInput, Tool};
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
    /// The CSV file as text (column names in the first row). Give this or `content_base64`.
    #[serde(default)]
    content: Option<String>,
    /// The file (CSV or `.xlsx`) in base64. Give this or `content`.
    #[serde(default)]
    content_base64: Option<String>,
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
}

/// The bytes of the file in `input`.
fn content(input: &mut CreateImportInput) -> Result<Vec<u8>, Error> {
    match (input.content.take(), input.content_base64.take()) {
        (Some(text), None) => Ok(text.into_bytes()),
        (None, Some(encoded)) => {
            base64::engine::general_purpose::STANDARD.decode(encoded.trim()).map_err(|_| {
                Error::validation(vec![FieldError::new(
                    "content_base64",
                    "base64",
                    "is not valid base64",
                )])
            })
        }
        _ => Err(Error::validation(vec![FieldError::new(
            "content",
            "one_of",
            "give the file in exactly one of `content` and `content_base64`",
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
        service,
    );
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
        Tool::new(
            "create_import",
            "Start a bulk import of a CSV file (text in `content`) or an .xlsx / CSV file (base64 in \
             `content_base64`) with an importer; needs the importer's permission. It runs in the background: \
             follow it with `get_import`, then `list_import_errors`. With `dry_run` nothing is written.",
            move |tenant: TenantContext, principal: Principal, mut input: CreateImportInput| {
                let create = create.clone();
                async move {
                    let bytes = content(&mut input)?;
                    let stream: crate::storage::ByteStream =
                        futures_util::stream::once(async move { Ok(bytes::Bytes::from(bytes)) }).boxed();
                    let request = NewImport {
                        importer: input.importer,
                        dry_run: input.dry_run,
                        format: input.format,
                        file_name: input.file_name,
                        mapping: input.mapping,
                    };
                    create.create(&tenant, &principal, request, stream).await
                }
            },
        )
        .for_any_signed_in(),
        Tool::new(
            "list_imports",
            "List bulk imports, newest first: your own, or every one of your tenant with `kernel.imports.manage`.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let list = list.clone();
                async move { list.list(&tenant, &principal, &input.page()?).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_import",
            "Get a bulk import: its status and progress (rows read, valid, failed, written).",
            move |tenant: TenantContext, principal: Principal, input: ImportRef| {
                let get = get.clone();
                async move { get.get(&tenant, &principal, input.id).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "cancel_import",
            "Cancel a bulk import that has not ended: it stops before its next batch (rows already written stay).",
            move |tenant: TenantContext, principal: Principal, input: ImportRef| {
                let cancel = cancel.clone();
                async move { cancel.cancel(&tenant, &principal, input.id).await }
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
                    let page = PageInput::new(input.limit, input.cursor, None).natural_page()?;
                    errors.errors(&tenant, &principal, input.id, &page).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}
