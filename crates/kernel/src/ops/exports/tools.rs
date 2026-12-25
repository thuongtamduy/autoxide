//! MCP tools of bulk export: they call exactly the `ExportService` functions REST calls, with the same checks.

use std::sync::Arc;

use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::rest::CreateExport;
use super::service::{ExportService, Wanted};
use crate::access::Principal;
use crate::error::Error;
use crate::http::Validate;
use crate::mcp::{Deleted, PageInput, Tool, language};
use crate::tenancy::TenantContext;

/// The largest file `download_export` answers with; a larger one is downloaded over REST.
const MAX_CONTENT: u64 = 1024 * 1024;

/// Which export.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportRef {
    /// Id of the export.
    id: Uuid,
}

/// The file of an export, as text.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExportContent {
    /// The name REST gives the file, e.g. `notes-notes-2026-12-24.csv`.
    file_name: String,
    /// The CSV: the column names, then one line per row.
    content: String,
}

/// The MCP tools of bulk export.
pub(crate) fn all(service: Arc<ExportService>) -> Vec<Tool> {
    let (exporters, create, list, get, download) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let delete = service;
    vec![
        Tool::new(
            "list_exporters",
            "List the exporters you may run (bulk export to a CSV file), by key, with the columns each writes and \
             the filters it takes, with their types.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let exporters = exporters.clone();
                async move { exporters.exporters(&tenant, &principal, &input.natural_page()?).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "create_export",
            "Start a bulk export of the rows you may see into a CSV file with an exporter; needs the exporter's \
             permission. `filters` narrow the rows (see `list_exporters` for those of each exporter). It runs in the background: follow it with `get_export`, then read the file with \
             `download_export`.",
            move |tenant: TenantContext, principal: Principal, input: CreateExport| {
                let create = create.clone();
                async move { create.create(&tenant, &principal, &input, language()).await }
            },
        )
        .for_any_signed_in(),
        Tool::new(
            "list_exports",
            "List bulk exports, newest first: your own, or every one of your tenant with `kernel.exports.manage`.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let list = list.clone();
                async move { list.list(&tenant, &principal, &input.page()?, language()).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_export",
            "Get a bulk export: its status, the rows written so far, when it expires.",
            move |tenant: TenantContext, principal: Principal, input: ExportRef| {
                let get = get.clone();
                async move { get.get(&tenant, &principal, input.id, language()).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "download_export",
            "Read the CSV file of a `succeeded` bulk export you started, up to 1 MiB; download a larger one over \
             REST. The download is recorded in the audit log.",
            move |tenant: TenantContext, principal: Principal, input: ExportRef| {
                let download = download.clone();
                async move {
                    let export = download
                        .download(&tenant, &principal, input.id, Wanted::UpTo(MAX_CONTENT))
                        .await?;
                    let bytes = export
                        .file
                        .content
                        .try_fold(Vec::new(), async |mut all: Vec<u8>, piece| {
                            all.extend_from_slice(&piece);
                            Ok(all)
                        })
                        .await?;
                    let content = String::from_utf8(bytes).map_err(Error::internal)?;
                    // BOM chỉ cho Excel: agent đọc chữ thẳng.
                    let content = content.strip_prefix('\u{feff}').unwrap_or(&content).to_owned();
                    Ok::<_, Error>(ExportContent { file_name: export.name, content })
                }
            },
        )
        .for_any_signed_in()
        .read_only()
        // File có thể chứa dữ liệu cá nhân: `no-store`, lớp idempotency không giữ lại bản sao.
        .returns_secret(),
        Tool::new(
            "delete_export",
            "Delete a bulk export and its file now instead of when it expires; one still running stops.",
            move |tenant: TenantContext, principal: Principal, input: ExportRef| {
                let delete = delete.clone();
                async move {
                    delete.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .for_any_signed_in()
        .destructive()
        .requires_approval_for_agent(),
    ]
}
