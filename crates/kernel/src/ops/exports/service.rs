//! The export service: what REST and MCP call (start a run, see it, list, delete, its file), and the events it records.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::reach::Reach;
use super::rest::CreateExport;
use super::rows::ExportRunRow;
use super::views::{ExportView, ExporterView};
use super::{CatalogExporter, ExportFilters, ExportRegistry, ExportSettings, files};
use crate::access::{Permission, Principal, PrincipalSnapshot, Recheck, Rights};
use crate::db::{Cond, Queries as _, TenantKey};
use crate::entitlement::EntitlementsHandle;
use crate::error::{Error, ErrorKind};
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::i18n::{Language, Translations};
use crate::job::{EnqueueOptions, Job, JobQueue};
use crate::ops::imports::message::Failure;
use crate::pagination::{Page, PageRequest, page_of};
use crate::storage::{Storage as _, StoredFile};
use crate::tenancy::{DatabaseRegistry, TenantContext};
use crate::time::Timestamp;

/// See and delete every export of your tenant; never the files.
pub(crate) const EXPORTS_MANAGE: Permission = Permission::new(
    "kernel.exports.manage",
    "See and delete every bulk export of your tenant, whoever started it (starting one needs the permission of the \
     exporter; only the person who started it gets the file).",
);

pub(crate) const EXPORT_CREATED: EventInfo =
    EventInfo::of::<ExportCreated>("A bulk export was started (`export_id`, `exporter`).");
pub(crate) const EXPORT_FINISHED: EventInfo = EventInfo::of::<ExportFinished>(
    "A bulk export ended (`status` `succeeded` or `failed`, with the rows and bytes of its file; \
     `requested_by`: the person who started it).",
);
pub(crate) const EXPORT_DOWNLOADED: EventInfo = EventInfo::of::<ExportDownloaded>(
    "The file of a bulk export was downloaded (`export_id`, `exporter`).",
);
pub(crate) const EXPORT_DELETED: EventInfo = EventInfo::of::<ExportDeleted>(
    "A bulk export and its file were deleted before their time (`export_id`, `exporter`, the `status` it had).",
);

/// The job that runs an export.
pub(crate) const RUN_EXPORT: &str = "kernel.run_export";

/// The job that runs an export with filters: a kind of its own, so that a server of a version without filters, running beside
/// this one during an upgrade, cannot take it and write a file of every row.
pub(crate) const RUN_FILTERED_EXPORT: &str = "kernel.run_filtered_export";

/// Runs of the export job: a failed run starts the file again, until the last one, which marks the export `failed`.
const RUN_ATTEMPTS: i32 = 5;

/// Runs of the export job with filters: a server without them fails it at once, so the waits (2 s doubling) should outlast the
/// time both versions run: 12 runs span 34 to 68 minutes.
const RUN_FILTERED_ATTEMPTS: i32 = 12;

/// Exports one person may have queued or running.
const MAX_OPEN: i64 = 3;

/// Payload of `kernel.export_created`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExportCreated {
    export_id: Uuid,
    exporter: String,
}

impl Event for ExportCreated {
    const NAME: &'static str = "kernel.export_created";
}

/// Payload of `kernel.export_finished`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExportFinished {
    pub export_id: Uuid,
    pub exporter: String,
    /// `succeeded` or `failed`.
    pub status: String,
    pub rows_written: i64,
    pub file_size: Option<i64>,
    /// Why the run failed, if it did.
    pub error_code: Option<String>,
    /// The person who started it.
    pub requested_by: Option<Uuid>,
}

impl Event for ExportFinished {
    const NAME: &'static str = "kernel.export_finished";
}

/// Payload of `kernel.export_downloaded`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExportDownloaded {
    export_id: Uuid,
    exporter: String,
}

impl Event for ExportDownloaded {
    const NAME: &'static str = "kernel.export_downloaded";
}

/// Payload of `kernel.export_deleted`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExportDeleted {
    export_id: Uuid,
    exporter: String,
    status: String,
}

impl Event for ExportDeleted {
    const NAME: &'static str = "kernel.export_deleted";
}

/// Payload of the job `kernel.run_export`: the run, and the person who started it (their permissions decide the rows).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunExport {
    pub export_id: Uuid,
    pub principal: PrincipalSnapshot,
}

impl Job for RunExport {
    const KIND: &'static str = RUN_EXPORT;
}

/// Payload of the job `kernel.run_filtered_export`. The filters themselves stay in the row of the run.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct RunFilteredExport(RunExport);

impl Job for RunFilteredExport {
    const KIND: &'static str = RUN_FILTERED_EXPORT;
}

/// The subject of the events of export `id`.
pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("kernel.export:{id}"))
}

/// States of a run that has not ended.
pub(crate) fn open_states() -> [String; 2] {
    ["queued".to_owned(), "running".to_owned()]
}

fn export_not_found(id: Uuid) -> Error {
    Error::not_found("export_not_found", "There is no export `{id}` you may see.")
        .with_param("id", id)
}

pub(crate) fn exporter_not_found(key: &str) -> Error {
    Error::not_found(
        "export_exporter_not_found",
        "No installed module offers exporter `{key}`; list them with `GET /api/v1/kernel/exports/exporters`.",
    )
    .with_param("key", key)
}

fn export_expired(id: Uuid) -> Error {
    Error::new(
        ErrorKind::Gone,
        "export_expired",
        "The file of export `{id}` is no longer kept. Start the export again.",
    )
    .with_param("id", id)
}

/// Deletes the files of runs `ids` (the runs `which` selects), before their rows are deleted: when the storage fails the
/// rows are still there to try again.
//
// Kết thúc lượt còn mở TRƯỚC khi xoá file: không thì lần chạy đang ghi có thể xong đúng giữa lúc xoá file và lúc xoá dòng, để
// lại một file không ai tìm ra ngay. Đã kết thúc rồi thì lần chạy đó tự xoá file của nó.
pub(super) async fn delete_files(
    databases: &DatabaseRegistry,
    tenant: &TenantContext,
    ids: &[Uuid],
    which: impl Fn() -> Cond<ExportRunRow>,
) -> Result<(), Error> {
    let stopped = Failure::of(&Error::conflict(
        "export_stopped",
        "The export was stopped because it is being deleted.",
    ))?;
    let now = Timestamp::now();
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<ExportRunRow>()
        .set(ExportRunRow::STATUS, "failed".to_owned())
        .set(ExportRunRow::ERROR_CODE, Some(stopped.code))
        .set(ExportRunRow::ERROR_MESSAGE, Some(stopped.sentence.message))
        .set(ExportRunRow::ERROR_PARAMS, stopped.sentence.params)
        .set(ExportRunRow::REACH, None)
        .set(ExportRunRow::FINISHED_AT, Some(now))
        .set(ExportRunRow::UPDATED_AT, now)
        .filter(which())
        .filter(ExportRunRow::STATUS.is_in(open_states()))
        .exec()
        .await?;
    transaction.commit().await?;
    // Không còn nơi lưu file (gỡ module `files`): không có gì để xoá.
    if databases.shared_storage().is_some() {
        let store = files::store(databases, tenant)?;
        for id in ids {
            files::delete_run(&store, *id).await?;
        }
    }
    Ok(())
}

/// The file of an export, ready to send.
pub(crate) struct ExportFile {
    pub name: String,
    pub file: StoredFile,
}

/// What a caller wants of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// The content, whatever its size.
    Content,
    /// The content if it has at most this many bytes (a tool's answer).
    UpTo(u64),
    /// Its name and size only (`HEAD`): not a download.
    Headers,
}

fn too_large(id: Uuid, size: u64, max: u64) -> Error {
    Error::conflict(
        "export_too_large_for_tool",
        "The file has {size} bytes, more than the {max} a tool answers with: download it with \
         `GET /api/v1/kernel/exports/{id}/download`.",
    )
    .with_param("size", size)
    .with_param("max", max)
    .with_param("id", id)
}

/// The export service behind REST and MCP. Cheap to share (`Arc`).
pub(crate) struct ExportService {
    pub(super) exporters: ExportRegistry,
    pub(super) databases: DatabaseRegistry,
    pub(super) outbox: Outbox,
    jobs: JobQueue,
    pub(super) settings: ExportSettings,
    pub(super) entitlements: EntitlementsHandle,
    pub(super) recheck: Recheck,
    translations: Translations,
}

impl std::fmt::Debug for ExportService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportService").field("settings", &self.settings).finish_non_exhaustive()
    }
}

impl ExportService {
    pub(crate) fn new(
        exporters: ExportRegistry,
        databases: DatabaseRegistry,
        outbox: Outbox,
        settings: ExportSettings,
        entitlements: EntitlementsHandle,
        recheck: Recheck,
        translations: Translations,
    ) -> Self {
        ExportService {
            exporters,
            databases,
            outbox,
            jobs: JobQueue::new(crate::builtin::NAME),
            settings,
            entitlements,
            recheck,
            translations,
        }
    }

    /// The person of `snapshot` as they may export with `found` NOW (see [`PrincipalSnapshot::recheck`]).
    pub(super) async fn check_again(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
        found: &CatalogExporter,
    ) -> Result<Principal, Error> {
        let permission = found.declared.permission();
        snapshot.recheck(tenant, &self.recheck, Rights::Acting, &[&permission]).await
    }

    /// The exporter `key` if `principal` may run it in `tenant`: its permission, its module in the plan, and a person a
    /// job can check again later (not one who entered from another tenant, nor one who views as another).
    async fn exporter(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
    ) -> Result<(CatalogExporter, Principal), Error> {
        let (found, _) = self.exporters.get(key)?.ok_or_else(|| exporter_not_found(key))?;
        principal.require(&found.declared.permission())?;
        // `false`: khách chỉ đọc vì thuê bao vẫn lấy được dữ liệu của mình ra.
        self.entitlements.admit_module(tenant.id(), found.module, false).await?;
        let now = self.check_again(tenant, &principal.snapshot(), &found).await?;
        Ok((found, now))
    }

    /// One page of the exporters `principal` may run in `tenant`, by key.
    pub(crate) async fn exporters(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ExporterView>, Error> {
        let mut views = Vec::new();
        for found in self.exporters.ready() {
            if principal.has(&found.declared.permission())
                && self.entitlements.admit_module(tenant.id(), found.module, false).await.is_ok()
            {
                views.push(ExporterView::from(&found));
            }
        }
        page_of(views, |view: &ExporterView| view.key.clone(), page)
    }

    /// Starts an export of what `principal` may see with the exporter and the filters of `input`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &CreateExport,
        language: Language,
    ) -> Result<ExportView, Error> {
        let (found, _) = self.exporter(tenant, principal, &input.exporter).await?;
        let filters = ExportFilters::read(&found.declared, &input.filters)?;
        let filters = (!filters.is_empty())
            .then(|| serde_json::to_string(&filters.to_json()))
            .transpose()
            .map_err(Error::internal)?;
        // Không có nơi lưu file thì từ chối ngay, không xếp một lượt chắc chắn hỏng.
        files::store(&self.databases, tenant)?;
        // Mỗi lượt giữ một worker tới một giờ: một người không chiếm hết. Kiểm mềm (hai lệnh cùng lúc có thể vượt một lượt).
        let open = tenant
            .db()
            .read_latest()
            .find::<ExportRunRow>()
            .filter(ExportRunRow::CREATED_BY.eq(principal.user_id()))
            .filter(ExportRunRow::STATUS.is_in(open_states()))
            .count()
            .await?;
        if open >= MAX_OPEN {
            return Err(Error::conflict(
                "export_too_many_open",
                "You already have {max} exports queued or running. Wait until one ends, or delete one.",
            )
            .with_param("max", MAX_OPEN));
        }
        let now = Timestamp::now();
        let row = ExportRunRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            exporter: found.declared.key().to_owned(),
            status: "queued".to_owned(),
            created_by: principal.user_id(),
            filters,
            attempt: None,
            reach: None,
            rows_written: 0,
            file_size: None,
            error_code: None,
            error_message: None,
            error_params: None,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
            expires_at: now + self.settings.retention(),
        };
        let job = RunExport { export_id: row.id, principal: principal.snapshot() };
        let options = EnqueueOptions {
            max_attempts: Some(if row.filters.is_some() {
                RUN_FILTERED_ATTEMPTS
            } else {
                RUN_ATTEMPTS
            }),
            ..EnqueueOptions::default().unique_key(format!("export:{}", row.id))
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        if row.filters.is_some() {
            self.jobs.enqueue(&transaction, tenant, &RunFilteredExport(job), options).await?;
        } else {
            self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        }
        // Job dọn của khách (một job mỗi khách, tự hoãn): xếp cùng lượt đầu tiên.
        let clean = super::clean::CleanExportFiles::default();
        self.jobs.enqueue(&transaction, tenant, &clean, super::clean::options()).await?;
        let event = ExportCreated { export_id: row.id, exporter: row.exporter.clone() };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(export_id = %row.id, exporter = %row.exporter, "export created");
        Ok(self.view(row, principal, language))
    }

    fn view(&self, row: ExportRunRow, viewer: &Principal, language: Language) -> ExportView {
        // Giá trị lọc đi cùng luật với file: chính người xuất, không phải người đang "xem như" họ, và còn quyền của exporter. API key
        // chỉ vài bản ghi hay chỉ một đơn vị của họ thì không: dòng của lượt không nói lượt đó lọc trong phạm vi nào, mà giá trị có thể
        // nói về đơn vị khác.
        let owner = row.created_by == viewer.user_id()
            && viewer.viewer().is_none()
            && !viewer.has_record_fence()
            && viewer.fence().is_none();
        let allowed = owner
            && self
                .exporters
                .ready()
                .iter()
                .find(|found| found.declared.key() == row.exporter)
                .is_some_and(|found| viewer.has(&found.declared.permission()));
        ExportView::new(row, allowed, &self.translations, language)
    }

    /// Run `id` if `principal` may see it: they started it, or they manage the tenant's exports.
    async fn visible(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ExportRunRow, Error> {
        let latest = tenant.db().read_latest();
        let row = latest.find::<ExportRunRow>().filter(ExportRunRow::ID.eq(id)).one().await?;
        let row = row.ok_or_else(|| export_not_found(id))?;
        principal.ask(|who| {
            let sees = row.created_by == who.user_id() || who.has(&EXPORTS_MANAGE);
            if sees { Ok(()) } else { Err(export_not_found(id)) }
        })?;
        Ok(row)
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        language: Language,
    ) -> Result<ExportView, Error> {
        Ok(self.view(self.visible(tenant, principal, id).await?, principal, language))
    }

    /// One page of the runs `principal` may see, newest first: their own, or every one with `kernel.exports.manage`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
        language: Language,
    ) -> Result<Page<ExportView>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<ExportRunRow>();
        if !principal.has(&EXPORTS_MANAGE) {
            find = find.filter(ExportRunRow::CREATED_BY.eq(principal.user_id()));
        }
        Ok(find.page(ExportRunRow::ID, page).await?.map(|row| self.view(row, principal, language)))
    }

    /// Deletes run `id` and its file; a run still going stops before its next page.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let row = self.visible(tenant, principal, id).await?;
        delete_files(&self.databases, tenant, &[id], || ExportRunRow::ID.eq(id)).await?;
        let transaction = tenant.db().begin_write().await?;
        let deleted =
            transaction.delete::<ExportRunRow>().filter(ExportRunRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            // Một lệnh xoá khác vừa xong trước.
            transaction.rollback().await?;
            return Err(export_not_found(id));
        }
        let event = ExportDeleted { export_id: id, exporter: row.exporter, status: row.status };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(export_id = %id, "export deleted");
        Ok(())
    }

    /// The file of run `id`, only for the person who started it, checked now as when it was made: the exporter's
    /// permission, the plan, and that they still reach everything the file may hold. Handing out the content records
    /// `kernel.export_downloaded`.
    pub(crate) async fn download(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        wanted: Wanted,
    ) -> Result<ExportFile, Error> {
        let row = self.visible(tenant, principal, id).await?;
        if row.created_by != principal.user_id() {
            return Err(Error::forbidden(
                "export_not_yours",
                "Only the person who started an export gets its file: it holds what that person may see. Start your \
                 own export.",
            ));
        }
        let (_, now) = self.exporter(tenant, principal, &row.exporter).await?;
        if row.expires_at <= Timestamp::now() {
            return Err(export_expired(id));
        }
        let (Some(attempt), Some(reach), "succeeded") =
            (row.attempt, row.reach.as_deref(), row.status.as_str())
        else {
            return Err(Error::conflict(
                "export_not_ready",
                "Export `{id}` has no file (`{status}`): wait until it is `succeeded`, or start it again if it failed.",
            )
            .with_param("id", id)
            .with_param("status", &row.status));
        };
        let reach: Reach = serde_json::from_str(reach).map_err(Error::internal)?;
        // Hạn trong dòng tính lúc tạo file; hạ `AUTOXIDE_SYNC_RETENTION_DAYS` sau đó thì dấu vết chia sẻ mất sớm hơn, nên tính lại.
        if reach.since() + self.settings.retention() <= Timestamp::now() {
            return Err(export_expired(id));
        }
        reach.check(&self.recheck, tenant, &now).await?;
        let store = files::store(&self.databases, tenant)?;
        let file = store.get(&files::key(id, attempt)).await?.ok_or_else(|| export_expired(id))?;
        if let Wanted::UpTo(max) = wanted
            && file.size > max
        {
            return Err(too_large(id, file.size, max));
        }
        if wanted != Wanted::Headers {
            // Ghi event TRƯỚC khi gửi byte nào: không ghi được thì không giao file.
            let event = ExportDownloaded { export_id: id, exporter: row.exporter.clone() };
            let transaction = tenant.db().begin_write().await?;
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
                .await?;
            transaction.commit().await?;
        }
        let day = row.created_at.to_rfc3339().chars().take(10).collect::<String>();
        Ok(ExportFile { name: format!("{}-{day}.csv", row.exporter.replace('.', "-")), file })
    }
}
