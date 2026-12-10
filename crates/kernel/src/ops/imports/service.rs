//! The import service: what REST and MCP call (create a run from a file, see it, list, cancel, its errors, the
//! template of an importer), the views they return and the events it records.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::rows::{ChunkRow, ErrorRow, ImportRunRow};
use super::source::{CHUNK_BYTES, Format};
use super::{CatalogImporter, ImportRegistry, ImportSettings};
use crate::access::{Permission, Principal, PrincipalSnapshot};
use crate::db::{Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::job::{EnqueueOptions, Job, JobQueue};
use crate::pagination::{Page, PageRequest, page_of};
use crate::storage::ByteStream;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// See and cancel every import of your tenant.
pub(crate) const IMPORTS_MANAGE: Permission = Permission::new(
    "kernel.imports.manage",
    "See and cancel every bulk import of your tenant, whoever started it (starting one needs the permission of \
     the importer).",
);

pub(crate) const IMPORT_CREATED: EventInfo = EventInfo::of::<ImportCreated>(
    "A bulk import was started (`import_id`, `importer`, `dry_run`, `file_name`, `file_size`).",
);
pub(crate) const IMPORT_FINISHED: EventInfo = EventInfo::of::<ImportFinished>(
    "A bulk import ended (`status` `succeeded` or `failed`, with the counts of rows read, valid, failed and \
     written).",
);
pub(crate) const IMPORT_CANCELLED: EventInfo =
    EventInfo::of::<ImportCancelled>("A bulk import was cancelled before it ended (`import_id`).");

/// The job that runs an import.
pub(crate) const RUN_IMPORT: &str = "kernel.run_import";

/// Runs of the import job: a failed run is retried (it goes on after the last committed batch) until the last one,
/// which marks the import `failed`.
const RUN_ATTEMPTS: i32 = 5;

/// Payload of `kernel.import_created`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImportCreated {
    import_id: Uuid,
    importer: String,
    dry_run: bool,
    file_name: Option<String>,
    file_size: i64,
}

impl Event for ImportCreated {
    const NAME: &'static str = "kernel.import_created";
}

/// Payload of `kernel.import_finished`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImportFinished {
    pub import_id: Uuid,
    pub importer: String,
    /// `succeeded` or `failed`.
    pub status: String,
    pub dry_run: bool,
    pub rows_read: i64,
    pub rows_valid: i64,
    pub rows_failed: i64,
    pub rows_written: i64,
    /// Why the whole run failed, if it did.
    pub error_code: Option<String>,
}

impl Event for ImportFinished {
    const NAME: &'static str = "kernel.import_finished";
}

/// Payload of `kernel.import_cancelled`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImportCancelled {
    import_id: Uuid,
    importer: String,
}

impl Event for ImportCancelled {
    const NAME: &'static str = "kernel.import_cancelled";
}

/// Payload of the job `kernel.run_import`: the run, and the person who started it (the importer checks each row
/// with their permissions).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunImport {
    pub import_id: Uuid,
    pub principal: PrincipalSnapshot,
}

impl Job for RunImport {
    const KIND: &'static str = RUN_IMPORT;
}

/// The subject of the events of import `id`.
pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("kernel.import:{id}"))
}

/// A column an importer reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImporterColumn)]
pub(crate) struct ColumnView {
    /// The header of the column in the file (or the target of `mapping`).
    #[schema(example = "title")]
    pub name: String,
    /// `text`, `integer`, `boolean`, `date` (`YYYY-MM-DD`), `timestamp` (RFC 3339) or `uuid`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Every row must have a value.
    pub required: bool,
    /// At most this many characters.
    pub max_length: Option<u32>,
    pub description: String,
}

/// An importer you may run: what it imports, the permission it needs, the columns it reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Importer)]
pub(crate) struct ImporterView {
    /// `<module>.<kind>`.
    #[schema(example = "notes.notes")]
    pub key: String,
    /// The module whose data it imports.
    pub module: String,
    pub description: String,
    /// The permission a person needs to start it.
    pub permission: String,
    pub columns: Vec<ColumnView>,
}

impl From<&CatalogImporter> for ImporterView {
    fn from(found: &CatalogImporter) -> Self {
        let importer = &found.importer;
        ImporterView {
            key: importer.key().to_owned(),
            module: found.module.to_owned(),
            description: importer.description().to_owned(),
            permission: importer.permission().name().to_owned(),
            columns: importer
                .columns()
                .iter()
                .map(|column| ColumnView {
                    name: column.name().to_owned(),
                    kind: column.kind().as_str().to_owned(),
                    required: column.is_required(),
                    max_length: column.limit(),
                    description: column.description().to_owned(),
                })
                .collect(),
        }
    }
}

/// Why a whole import failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImportFailure)]
pub(crate) struct FailureView {
    pub code: String,
    pub message: String,
}

/// A bulk import: one importer over one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Import)]
pub(crate) struct ImportView {
    pub id: Uuid,
    #[schema(example = "notes.notes")]
    pub importer: String,
    /// `queued`, `running`, `succeeded` (every row was read; see `rows_failed`), `failed` (see `error`) or
    /// `cancelled`. `uploading` while the file is still arriving.
    #[schema(example = "succeeded")]
    pub status: String,
    /// Only checks the rows; nothing is written.
    pub dry_run: bool,
    /// `csv` or `xlsx`.
    pub format: String,
    pub file_name: Option<String>,
    /// Bytes of the file.
    pub file_size: i64,
    /// Header in the file → column of the importer.
    pub mapping: BTreeMap<String, String>,
    pub created_by: Uuid,
    /// Data rows in the file, once counted.
    pub total_rows: Option<i64>,
    /// Data rows read so far.
    pub rows_read: i64,
    /// Rows that passed every check.
    pub rows_valid: i64,
    /// Rows with at least one error (see `GET /kernel/imports/{id}/errors`).
    pub rows_failed: i64,
    /// Rows saved (0 for a dry run).
    pub rows_written: i64,
    /// Errors kept for download; past the limit (`AUTOXIDE_IMPORT_MAX_ERRORS`) more rows fail than errors are kept.
    pub errors_stored: i64,
    /// Why the whole run failed (`status` `failed`).
    pub error: Option<FailureView>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

impl From<ImportRunRow> for ImportView {
    fn from(row: ImportRunRow) -> Self {
        ImportView {
            id: row.id,
            importer: row.importer,
            status: row.status,
            dry_run: row.dry_run,
            format: row.format,
            file_name: row.file_name,
            file_size: row.file_size,
            mapping: serde_json::from_str(&row.mapping).unwrap_or_default(),
            created_by: row.created_by,
            total_rows: row.total_rows,
            rows_read: row.rows_read,
            rows_valid: row.rows_valid,
            rows_failed: row.rows_failed,
            rows_written: row.rows_written,
            errors_stored: row.errors_stored,
            error: row
                .error_code
                .map(|code| FailureView { code, message: row.error_message.unwrap_or_default() }),
            created_at: row.created_at,
            updated_at: row.updated_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

/// One problem of one row of an imported file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImportRowError)]
pub(crate) struct ErrorView {
    /// The row in the file (the header is row 1).
    pub row: i64,
    /// The column of the importer; `null`: the whole row.
    pub column: Option<String>,
    #[schema(example = "required")]
    pub code: String,
    pub message: String,
}

impl From<ErrorRow> for ErrorView {
    fn from(row: ErrorRow) -> Self {
        ErrorView {
            row: row.row_number,
            column: row.column_name,
            code: row.code,
            message: row.message,
        }
    }
}

/// What to import: the importer, whether only to check, the format (found from the file when left out), the file
/// name, and which header of the file goes to which column.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewImport {
    pub importer: String,
    pub dry_run: bool,
    pub format: Option<String>,
    pub file_name: Option<String>,
    pub mapping: BTreeMap<String, String>,
}

/// States of a run that has not ended.
pub(crate) const OPEN: [&str; 3] = ["uploading", "queued", "running"];

fn import_not_found(id: Uuid) -> Error {
    Error::not_found("import_not_found", "There is no import `{id}` you may see.")
        .with_param("id", id)
}

fn importer_not_found(key: &str) -> Error {
    Error::not_found(
        "import_importer_not_found",
        "No installed module offers importer `{key}`; list them with `GET /api/v1/kernel/imports/importers`.",
    )
    .with_param("key", key)
}

fn too_large(max: usize) -> Error {
    Error::new(
        crate::error::ErrorKind::PayloadTooLarge,
        "import_too_large",
        "The file is larger than {max} bytes (`AUTOXIDE_IMPORT_MAX_BYTES`): split it into smaller files.",
    )
    .with_param("max", max)
}

/// The import service behind REST and MCP. Cheap to share (`Arc`).
pub(crate) struct ImportService {
    registry: ImportRegistry,
    outbox: Outbox,
    jobs: JobQueue,
    settings: ImportSettings,
    /// The tenants' plans: an importer of a module the plan leaves out, or of a read-only tenant, is refused as the
    /// module's own routes are (the import routes are the kernel's, which no plan turns off).
    entitlements: crate::entitlement::EntitlementsHandle,
}

impl std::fmt::Debug for ImportService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportService").field("settings", &self.settings).finish_non_exhaustive()
    }
}

impl ImportService {
    pub(crate) fn new(
        registry: ImportRegistry,
        outbox: Outbox,
        settings: ImportSettings,
        entitlements: crate::entitlement::EntitlementsHandle,
    ) -> Self {
        let jobs = JobQueue::new(crate::builtin::NAME);
        ImportService { registry, outbox, jobs, settings, entitlements }
    }

    /// Refuses as the plan gate of `module`'s own routes does: the tenant's plan leaves the module out
    /// (`module_not_enabled`), or, when the import `writes`, the tenant is read-only by its subscription
    /// (`tenant_read_only`).
    pub(crate) async fn plan_allows(
        &self,
        tenant: crate::tenancy::TenantId,
        module: &str,
        writes: bool,
    ) -> Result<(), Error> {
        let entitlements = &self.entitlements;
        if !entitlements.is_enforced() || entitlements.catalog().is_always_enabled(module) {
            return Ok(());
        }
        let snapshot = entitlements.snapshot(tenant).await?;
        if !snapshot.has_module(module) {
            return Err(crate::entitlement::module_not_enabled(module));
        }
        if writes && snapshot.access == crate::entitlement::TenantAccess::ReadOnly {
            return Err(crate::tenancy::errors::tenant_read_only());
        }
        Ok(())
    }

    pub(crate) fn settings(&self) -> &ImportSettings {
        &self.settings
    }

    pub(crate) fn registry(&self) -> &ImportRegistry {
        &self.registry
    }

    pub(crate) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// The importer `key` if `principal` may run it in `tenant` (its permission, and its module in the plan).
    async fn importer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        writes: bool,
    ) -> Result<CatalogImporter, Error> {
        let (found, _) = self.registry.get(key)?.ok_or_else(|| importer_not_found(key))?;
        principal.require(&found.importer.permission())?;
        self.plan_allows(tenant.id(), found.module, writes).await?;
        Ok(found)
    }

    /// One page of the importers `principal` may run in `tenant`, by key.
    pub(crate) async fn importers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ImporterView>, Error> {
        let mut views = Vec::new();
        for found in self.registry.ready() {
            if principal.has(&found.importer.permission())
                && self.plan_allows(tenant.id(), found.module, false).await.is_ok()
            {
                views.push(ImporterView::from(&found));
            }
        }
        page_of(views, |view: &ImporterView| view.key.clone(), page)
    }

    /// The CSV template of importer `key`: one header line with its columns.
    pub(crate) async fn template(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
    ) -> Result<String, Error> {
        let found = self.importer(tenant, principal, key, false).await?;
        Ok(super::csv::line(found.importer.columns().iter().map(|column| column.name())))
    }

    /// Checks `mapping` against the columns of `found`: every target is a declared column, at most once.
    fn check_mapping(
        found: &CatalogImporter,
        mapping: &BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let mut problems = Vec::new();
        let mut targets = BTreeSet::new();
        for (header, column) in mapping {
            if header.trim().is_empty() || header.chars().count() > 255 {
                problems.push(FieldError::new(
                    "mapping",
                    "header",
                    "a header must have 1 to 255 characters",
                ));
            }
            if !found.importer.columns().iter().any(|declared| declared.name() == column) {
                problems.push(
                    FieldError::new(
                        "mapping",
                        "unknown_column",
                        "importer has no column `{column}`",
                    )
                    .with_param("column", column),
                );
            } else if !targets.insert(column.as_str()) {
                problems.push(
                    FieldError::new(
                        "mapping",
                        "duplicate_column",
                        "column `{column}` is mapped twice",
                    )
                    .with_param("column", column),
                );
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    /// Starts an import of `content` by `principal`: keeps the file in the tenant's database, then queues the job.
    /// The whole file is checked against the size limit as it arrives; nothing waits on the network inside a
    /// transaction (each piece is saved in its own short one).
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewImport,
        content: ByteStream,
    ) -> Result<ImportView, Error> {
        let found = self.importer(tenant, principal, &input.importer, true).await?;
        Self::check_mapping(&found, &input.mapping)?;
        let mut problems = Vec::new();
        let format = match input.format.as_deref() {
            None => None,
            Some(name) => match Format::parse(name) {
                Some(format) => Some(format),
                None => {
                    problems.push(FieldError::new("format", "format", "must be `csv` or `xlsx`"));
                    None
                }
            },
        };
        let file_name =
            input.file_name.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
        if file_name.as_ref().is_some_and(|name| name.chars().count() > 255) {
            problems.push(FieldError::new("file_name", "length", "must be at most 255 characters"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let mut incoming =
            Incoming { content, pending: Vec::new(), received: 0, max: self.settings.max_bytes };
        let first = incoming.piece().await?;
        if first.is_empty() {
            return Err(Error::validation(vec![FieldError::new(
                "file",
                "empty",
                "the file is empty: send the content of the file as the body",
            )]));
        }
        let format = format.unwrap_or_else(|| Format::sniff(&first));
        let now = Timestamp::now();
        let mut row = ImportRunRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            importer: found.importer.key().to_owned(),
            status: "uploading".to_owned(),
            dry_run: input.dry_run,
            format: format.as_str().to_owned(),
            file_name,
            file_size: 0,
            mapping: serde_json::to_string(&input.mapping).map_err(Error::internal)?,
            created_by: principal.user_id(),
            total_rows: None,
            rows_read: 0,
            rows_valid: 0,
            rows_failed: 0,
            rows_written: 0,
            errors_stored: 0,
            error_code: None,
            error_message: None,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        // Job dọn lượt cũ của khách (một job mỗi khách, tự hoãn mỗi ngày): xếp cùng dòng lượt đầu tiên, để cả lượt tải
        // lên bị bỏ dở (xoá không được) cũng được dọn.
        let clean = super::clean::CleanTenantImports::default();
        self.jobs.enqueue(&transaction, tenant, &clean, super::clean::options()).await?;
        transaction.commit().await?;
        // Từ đây lượt đã có: lỗi giữa chừng thì xoá lượt và khối đã ghi (xoá lỗi thì job dọn hằng ngày xoá sau).
        match self.upload(tenant, row.id, first, &mut incoming).await {
            Ok(size) => row.file_size = size,
            Err(error) => {
                if let Err(cleanup) = self.discard(tenant, row.id).await {
                    tracing::warn!(import_id = %row.id, error = %cleanup, "cannot discard an import whose upload failed");
                }
                return Err(error);
            }
        }
        let transaction = tenant.db().begin_write().await?;
        let now = Timestamp::now();
        // Chỉ khi lượt còn `uploading`: bị huỷ trong lúc tải lên thì không xếp job, xoá các khối đã ghi sau lệnh huỷ.
        let queued = transaction
            .update::<ImportRunRow>()
            .set(ImportRunRow::STATUS, "queued".to_owned())
            .set(ImportRunRow::FILE_SIZE, row.file_size)
            .set(ImportRunRow::UPDATED_AT, now)
            .filter(ImportRunRow::ID.eq(row.id))
            .filter(ImportRunRow::STATUS.eq("uploading".to_owned()))
            .exec()
            .await?;
        if queued != 1 {
            transaction.rollback().await?;
            if let Err(cleanup) = self.drop_chunks(tenant, row.id).await {
                tracing::warn!(import_id = %row.id, error = %cleanup, "cannot delete the file of an import cancelled during its upload");
            }
            return Err(Error::conflict(
                "import_cancelled",
                "Import `{id}` was cancelled while its file was uploading; nothing will be imported.",
            )
            .with_param("id", row.id));
        }
        let job = RunImport { import_id: row.id, principal: principal.snapshot() };
        let options = EnqueueOptions {
            max_attempts: Some(RUN_ATTEMPTS),
            ..EnqueueOptions::default().unique_key(format!("import:{}", row.id))
        };
        self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        let event = ImportCreated {
            import_id: row.id,
            importer: row.importer.clone(),
            dry_run: row.dry_run,
            file_name: row.file_name.clone(),
            file_size: row.file_size,
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        row.status = "queued".to_owned();
        row.updated_at = now;
        tracing::info!(import_id = %row.id, importer = %row.importer, dry_run = row.dry_run, size = row.file_size, "import created");
        Ok(row.into())
    }

    /// Saves the file of run `id`, piece by piece, each in its own short transaction; returns its size.
    async fn upload(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        first: Vec<u8>,
        incoming: &mut Incoming,
    ) -> Result<i64, Error> {
        let mut piece = first;
        let mut seq = 0;
        while !piece.is_empty() {
            let transaction = tenant.db().begin_write().await?;
            let chunk = ChunkRow {
                tenant_id: TenantKey::new(tenant.id()),
                import_id: id,
                seq,
                data: piece,
            };
            transaction.insert(chunk).exec().await?;
            transaction.commit().await?;
            seq += 1;
            piece = incoming.piece().await?;
        }
        i64::try_from(incoming.received).map_err(Error::internal)
    }

    /// Deletes the file of run `id`.
    async fn drop_chunks(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.eq(id)).exec().await?;
        transaction.commit().await
    }

    /// Deletes run `id` and its file (an upload that failed).
    async fn discard(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.eq(id)).exec().await?;
        transaction.delete::<ImportRunRow>().filter(ImportRunRow::ID.eq(id)).exec().await?;
        transaction.commit().await
    }

    /// Run `id` if `principal` may see it: they started it, or they manage the tenant's imports.
    async fn visible(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ImportRunRow, Error> {
        let row = tenant
            .db()
            .read_latest()
            .find::<ImportRunRow>()
            .filter(ImportRunRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| import_not_found(id))?;
        if may_see(principal, &row) { Ok(row) } else { Err(import_not_found(id)) }
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ImportView, Error> {
        Ok(self.visible(tenant, principal, id).await?.into())
    }

    /// One page of the runs `principal` may see, newest first: their own, or every one with
    /// `kernel.imports.manage`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ImportView>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<ImportRunRow>();
        if !principal.has(&IMPORTS_MANAGE) {
            find = find.filter(ImportRunRow::CREATED_BY.eq(principal.user_id()));
        }
        Ok(find.page(ImportRunRow::ID, page).await?.map(ImportView::from))
    }

    /// Cancels run `id`: a run still uploading, queued or running stops at its next batch (what committed stays
    /// written); the file is deleted. A run that already ended cannot be cancelled.
    pub(crate) async fn cancel(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ImportView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<ImportRunRow>()
            .filter(ImportRunRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .filter(|row| may_see(principal, row))
            .ok_or_else(|| import_not_found(id))?;
        if !OPEN.contains(&row.status.as_str()) {
            return Err(Error::conflict(
                "import_not_cancellable",
                "Import `{id}` already ended (`{status}`): there is nothing to cancel.",
            )
            .with_param("id", id)
            .with_param("status", &row.status));
        }
        let now = Timestamp::now();
        let after = transaction
            .update::<ImportRunRow>()
            .set(ImportRunRow::STATUS, "cancelled".to_owned())
            .set(ImportRunRow::FINISHED_AT, Some(now))
            .set(ImportRunRow::UPDATED_AT, now)
            .filter(ImportRunRow::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| import_not_found(id))?;
        transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.eq(id)).exec().await?;
        let event = ImportCancelled { import_id: id, importer: row.importer.clone() };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(import_id = %id, "import cancelled");
        Ok(after.into())
    }

    /// One page of the errors of run `id`, in row order.
    pub(crate) async fn errors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<ErrorView>, Error> {
        self.visible(tenant, principal, id).await?;
        let page = tenant
            .db()
            .read_latest()
            .find::<ErrorRow>()
            .filter(ErrorRow::IMPORT_ID.eq(id))
            .page_by_keyed(
                ErrorRow::SEQ,
                |row| row.seq,
                ErrorRow::IMPORT_ID,
                |row| row.import_id,
                page,
            )
            .await?;
        Ok(page.map(ErrorView::from))
    }

    /// Every stored error of run `id` as CSV (`row,column,code,message`), cells defused against formulas.
    pub(crate) async fn errors_csv(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<String, Error> {
        self.visible(tenant, principal, id).await?;
        let mut out = super::csv::line(["row", "column", "code", "message"]);
        let mut after = 0;
        loop {
            // Đọc theo lô 1 000 lỗi (tối đa `AUTOXIDE_IMPORT_MAX_ERRORS`), theo khoá chính.
            let rows = tenant
                .db()
                .read_latest()
                .find::<ErrorRow>()
                .filter(ErrorRow::IMPORT_ID.eq(id))
                .filter(ErrorRow::SEQ.gt(after))
                .order_asc(ErrorRow::SEQ)
                .limit(1000)
                .all()
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.seq;
            for row in rows {
                let number = row.row_number.to_string();
                out.push_str(&super::csv::line([
                    number.as_str(),
                    row.column_name.as_deref().unwrap_or_default(),
                    row.code.as_str(),
                    row.message.as_str(),
                ]));
            }
        }
        Ok(out)
    }
}

/// Whether `principal` may see run `row`.
fn may_see(principal: &Principal, row: &ImportRunRow) -> bool {
    row.created_by == principal.user_id() || principal.has(&IMPORTS_MANAGE)
}

/// The file arriving in the request, cut into pieces of `CHUNK_BYTES`.
struct Incoming {
    content: ByteStream,
    /// Bytes read past the last piece.
    pending: Vec<u8>,
    /// Every byte read so far, refused past `max`.
    received: usize,
    max: usize,
}

impl Incoming {
    /// The next piece: `CHUNK_BYTES`, or fewer at the end; empty once the file ended.
    async fn piece(&mut self) -> Result<Vec<u8>, Error> {
        while self.pending.len() < CHUNK_BYTES {
            let Some(next) = self.content.next().await else { break };
            let next: Bytes = next?;
            self.received += next.len();
            if self.received > self.max {
                return Err(too_large(self.max));
            }
            self.pending.extend_from_slice(&next);
        }
        let rest = self.pending.split_off(self.pending.len().min(CHUNK_BYTES));
        Ok(std::mem::replace(&mut self.pending, rest))
    }
}
