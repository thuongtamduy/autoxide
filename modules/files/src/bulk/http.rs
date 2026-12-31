//! Endpoint REST và tool MCP của lệnh trên nhiều file: cùng service (`bulk.rs`), cùng permission với lệnh đơn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Move, Moved};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![delete_files, restore_files].with_state(service)
}

/// Files to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileIds {
    /// Ids of the files, 1 to 100. One given twice counts once.
    #[validate(length(min = 1, max = 100))]
    #[schema(example = json!(["0190b6c1-7d1e-7c6a-9a51-3a3f7c1e9b20"]))]
    ids: Vec<Uuid>,
}

/// What happened to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileOutcome {
    /// Done now.
    Changed,
    /// It was already so before this request.
    Unchanged,
    /// Not done: `code` and `message` say why.
    Refused,
}

/// The result of a request for one of its files.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FileResult {
    id: Uuid,
    /// `changed`; `unchanged`: it was already so; `refused`: not done, see `code`.
    outcome: FileOutcome,
    /// Why it was refused: the code the request for that file alone would answer, e.g. `files.file_not_found`. `null` unless
    /// `refused`.
    #[schema(example = "files.file_kept")]
    code: Option<String>,
    /// The reason in words, in the language of `Accept-Language`. `null` unless `refused`.
    message: Option<String>,
}

/// One result per file, in the order asked.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FileResults {
    results: Vec<FileResult>,
    /// How many files were refused: `0` when everything is as asked.
    refused: u32,
}

impl FileResults {
    fn of(service: &FileService, moved: Vec<Moved>, language: Language) -> Self {
        let results: Vec<FileResult> = moved
            .into_iter()
            .map(|(id, outcome)| {
                let (outcome, error) = match outcome {
                    Ok(true) => (FileOutcome::Changed, None),
                    Ok(false) => (FileOutcome::Unchanged, None),
                    Err(error) => (FileOutcome::Refused, Some(error)),
                };
                FileResult {
                    id,
                    outcome,
                    code: error.as_ref().map(|error| error.code().to_owned()),
                    message: error.map(|error| service.translations.message(&error, language)),
                }
            })
            .collect();
        let refused = results.iter().filter(|one| one.outcome == FileOutcome::Refused).count();
        FileResults { results, refused: u32::try_from(refused).unwrap_or(u32::MAX) }
    }
}

async fn run(
    service: &FileService,
    tenant: &TenantContext,
    principal: &Principal,
    (ids, to): (Vec<Uuid>, Move),
    language: Language,
) -> Result<FileResults, Error> {
    let moved = service.move_files(tenant, principal, &ids, to).await?;
    Ok(FileResults::of(service, moved, language))
}

/// Move several files to the trash.
///
/// Each file as `DELETE /api/v1/files/{id}` would: `files.upload` for your own files, `files.manage` for anyone's, and a file a
/// record must keep (`files.file_kept`) or a quarantined one (`files.quarantined`) is refused. The answer has one result per
/// file; one refused does not stop the others. Safe to send again as it is: a file already in the trash is `unchanged`.
/// Restore them with `POST /api/v1/files/trash/restore`.
#[endpoint(
    post,
    path = "/trash",
    permission = ["files.upload", "files.manage"],
    operation_id = "delete_files",
    request_body = FileIds,
    responses(
        (status = 200, description = "What happened to each file; look at `refused` even though the status is 200.", body = Data<FileResults>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (code `permission_denied`), or your sign-in must be confirmed first (`step_up_required`). No file was changed.", body = Problem),
        (status = 422, description = "`ids` is empty, too long or not a list of ids; see `errors`.", body = Problem),
    )
)]
async fn delete_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<FileIds>,
) -> Result<Data<FileResults>, Error> {
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let asked = (input.ids, Move::ToTrash);
    Ok(Data { data: run(&service, &tenant, &principal, asked, language).await? })
}

/// Restore several files from the trash.
///
/// Each file as `POST /api/v1/files/{id}/restore` would: `files.upload` for your own files, `files.manage` for anyone's. The
/// answer has one result per file; one refused does not stop the others. Safe to send again as it is: a file that is not in the trash any more is `unchanged`.
#[endpoint(
    post,
    path = "/trash/restore",
    permission = ["files.upload", "files.manage"],
    operation_id = "restore_files",
    request_body = FileIds,
    responses(
        (status = 200, description = "What happened to each file; look at `refused` even though the status is 200.", body = Data<FileResults>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (code `permission_denied`), or your sign-in must be confirmed first (`step_up_required`). No file was changed.", body = Problem),
        (status = 422, description = "`ids` is empty, too long or not a list of ids; see `errors`.", body = Problem),
    )
)]
async fn restore_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<FileIds>,
) -> Result<Data<FileResults>, Error> {
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let asked = (input.ids, Move::OutOfTrash);
    Ok(Data { data: run(&service, &tenant, &principal, asked, language).await? })
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (delete, restore) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "delete_files",
            "Move up to 100 files to the trash at once, each under the rules of `delete_file`. Answers one result per file \
             (`changed`, `unchanged` when it was there already, or `refused` with a `code`); one refused does not stop the \
             others. Undo with `restore_files`.",
            move |tenant: TenantContext, principal: Principal, input: FileIds| {
                let service = delete.clone();
                async move {
                    let language = autoxide_kernel::mcp::language();
                    run(&service, &tenant, &principal, (input.ids, Move::ToTrash), language).await
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "restore_files",
            "Restore up to 100 files from the trash at once, each under the rules of `restore_file`. Answers one result per \
             file, like `delete_files`.",
            move |tenant: TenantContext, principal: Principal, input: FileIds| {
                let service = restore.clone();
                async move {
                    let language = autoxide_kernel::mcp::language();
                    run(&service, &tenant, &principal, (input.ids, Move::OutOfTrash), language).await
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
    ]
}
