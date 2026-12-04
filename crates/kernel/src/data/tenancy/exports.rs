//! Export of a whole tenant's data (step 35 "design 2 review", A-b9).
//!
//! One export run is one `kernel_tenant_exports` row (control plane) and one `kernel.export_tenant` job of
//! the control database: the job reads every row of the tenant in every tenant-level table (the same
//! column-typed reading as a tenant move) and writes it as ONE JSON Lines file to the tenant's store
//! (`exports/<id>.jsonl`). The job queue / outbox and secret columns (hashes, secrets) are left out. The
//! content of files users uploaded is NOT in the export (the export has `files_file` / `media_*` rows
//! pointing to them; download each file through the module's API).
//!
//! - The tenant's own administrators (`kernel.data.export`) can request an export; platform staff
//!   (`kernel.tenants.operate`) can export another tenant only after ENTERING that tenant through a support
//!   access grant that is still valid. Requesting, downloading and
//!   creating a link all write events into the tenant itself.
//! - Download with a signed-in request, or with a time-limited link (24 hours) to open in a browser.
//! - The file is kept `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS` days (default 30), then a cleanup job deletes
//!   it.
//! - The `plans` module requests an export itself when a subscription is canceled.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;

use crate::http::Validate;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{DatabaseRegistry, TenantContext, TenantId, errors};
use crate::access::{Permission, Principal, Risk};
use crate::config::Setting;
use crate::db::{Queries as _, TenantKey};
use crate::error::Error;
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use crate::response::{Created, Data, Problem};
use crate::storage::{Storage, TenantStorage};
use uuid::Uuid;

/// Job that exports one tenant (a control-database job).
pub(crate) const EXPORT_TENANT: &str = "kernel.export_tenant";
/// Job that cleans up expired exports (daily, control database).
pub(crate) const CLEAN_EXPORTS: &str = "kernel.clean_exports";
/// The download link that needs no sign-in lives this long.
const LINK_HOURS: i64 = 24;

pub const EXPORT_RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS",
    "Days a tenant data export is kept for download before it is deleted (1 to 365).",
)
.with_default("30");

/// Event written into the exported tenant ITSELF (the tenant's audit shows who exported and through which
/// path, including a platform staff member's support access grant).
pub(crate) const TENANT_EXPORT_REQUESTED: EventInfo = EventInfo::of::<ExportRequested<'static>>(
    "An export of all the data of the tenant was requested (`export_id`, `reason`).",
);
pub(crate) const TENANT_EXPORT_ACCESSED: EventInfo = EventInfo::of::<ExportAccessed>(
    "A data export of the tenant was downloaded or got a download link (`export_id`, `via`: \
     `download`, `link_created` or `link`).",
);

/// Payload of `kernel.tenant_export_requested`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct ExportRequested<'a> {
    export_id: Uuid,
    reason: &'a str,
}

impl Event for ExportRequested<'_> {
    const NAME: &'static str = "kernel.tenant_export_requested";
}

pub(crate) const TENANT_EXPORT_CANCELLED: EventInfo = EventInfo::of::<ExportCancelled>(
    "A data export of the tenant was cancelled before it was ready (`export_id`).",
);

/// Payload of `kernel.tenant_export_cancelled`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct ExportCancelled {
    export_id: Uuid,
}

impl Event for ExportCancelled {
    const NAME: &'static str = "kernel.tenant_export_cancelled";
}

/// Runs of the export job: a failed run is retried until the last one, which marks the export `failed`.
const EXPORT_ATTEMPTS: i32 = 3;

/// A run still `pending` / `running` this long after it was asked for is failed by the daily cleanup.
const STALE_AFTER: SignedDuration = SignedDuration::from_hours(24 * 7);

/// How often a running export checks whether it was cancelled.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Payload of `kernel.tenant_export_accessed`; `via` is `download`, `link_created` or `link`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct ExportAccessed {
    export_id: Uuid,
    via: &'static str,
}

impl Event for ExportAccessed {
    const NAME: &'static str = "kernel.tenant_export_accessed";
}

/// Permission of a tenant's administrator: export all of their own tenant's data.
pub const DATA_EXPORT: Permission = Permission::new(
    "kernel.data.export",
    "Export all the data of your tenant as one file (to keep a copy or move to another service).",
)
.with_risk(Risk::SensitiveData);

/// A row of `kernel_tenant_exports` (control plane). The table carries `tenant_id`, so it is read and written
/// through the handle of the row's tenant (`ControlPlane::tenant`), or of every tenant (`all_tenants`) where the
/// tenant is not known yet (the job, the link token, the cleanup).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenant_exports", scope = tenant)]
pub(crate) struct ExportRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// `pending`, `running`, `ready`, `failed`, `expired`, `cancelled`.
    pub status: String,
    /// `manual` or `subscription_canceled`.
    pub reason: String,
    pub requested_by: Option<Uuid>,
    /// JSON `[{"table": …, "rows": …}]`.
    pub tables: String,
    pub size: Option<i64>,
    pub error: Option<String>,
    /// Hash of the token in the currently valid download link.
    pub link_hash: Option<String>,
    pub link_expires_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The states of an export that has not finished.
fn unfinished_states() -> [String; 2] {
    ["pending".to_owned(), "running".to_owned()]
}

/// An export of all the data of a tenant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantExport {
    pub id: Uuid,
    pub tenant_id: Uuid,
    /// `pending`, `running`, `ready` (download it), `failed` (see `error`), `cancelled` or `expired`
    /// (deleted after the retention days).
    #[schema(example = "ready")]
    pub status: String,
    /// `manual`, or `subscription_canceled` when the subscription was canceled.
    pub reason: String,
    pub requested_by: Option<Uuid>,
    /// Rows exported per table.
    pub tables: Vec<super::moves::TenantTableRows>,
    /// Size of the file in bytes, once ready.
    pub size: Option<i64>,
    pub error: Option<String>,
    /// The file is deleted after this time.
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl From<ExportRow> for TenantExport {
    fn from(row: ExportRow) -> Self {
        TenantExport {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            status: row.status,
            reason: row.reason,
            requested_by: row.requested_by,
            tables: serde_json::from_str(&row.tables).unwrap_or_default(),
            size: row.size,
            error: row.error,
            expires_at: row.expires_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// A link to download an export without signing in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantExportLink {
    /// Path to open, relative to the API, e.g. `/api/v1/kernel/exports/download?token=…`. Anyone
    /// with it can download until `expires_at`; a new link replaces the previous one.
    pub url: String,
    pub expires_at: Timestamp,
}

#[derive(Debug, Serialize, Deserialize)]
struct ExportTenant {
    export_id: Uuid,
    /// Who asked for the run, for `kernel.tenant_export_requested` (the job writes it if the request could not).
    /// Missing in jobs queued before this field existed: the request wrote the event then.
    #[serde(default)]
    requested_by: Option<run::Requester>,
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Id of event `name` about export `export` that happened at `at` (the request: `created_at`; the cancel:
/// `updated_at`): a UUIDv7 at that moment (ordered like other events) whose random part is taken from the event
/// name and the export id — the same event of the same export always gets the same id, and two events of one
/// export never share one, even within the same millisecond.
fn event_id(name: &str, export: Uuid, at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or(0);
    let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut hasher, name.as_bytes());
    sha2::Digest::update(&mut hasher, export.as_bytes());
    let digest = sha2::Digest::finalize(hasher);
    let mut random = [0u8; 10];
    for (slot, byte) in random.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    uuid::Builder::from_unix_timestamp_millis(millis, &random).into_uuid()
}

/// Tenant data export. Published by the `kernel` module (`context.require::<TenantExports>()`).
pub struct TenantExports {
    registry: DatabaseRegistry,
    setup: super::moves::MoveSetup,
    jobs: JobQueue,
    outbox: Outbox,
    retention: SignedDuration,
}

impl std::fmt::Debug for TenantExports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantExports").field("retention", &self.retention).finish_non_exhaustive()
    }
}

impl TenantExports {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        setup: super::moves::MoveSetup,
        jobs: JobQueue,
        outbox: Outbox,
        retention_days: i64,
    ) -> Self {
        TenantExports {
            registry,
            setup,
            jobs,
            outbox,
            retention: SignedDuration::from_hours(24 * retention_days),
        }
    }

    fn control(&self) -> &crate::database::Database {
        self.registry.control()
    }

    /// The kernel's handle on the control database.
    fn plane(&self) -> crate::db::ControlPlane {
        super::admin::plane(self.control())
    }

    /// Requests an export of tenant `tenant`'s data (`reason`: `manual`, `subscription_canceled`). If a run is
    /// already unfinished it returns that run and queues no more. `kernel.tenant_export_requested` is recorded
    /// exactly once per run: the run (control database) and the event (the tenant's database) are separate
    /// transactions, so if writing the event fails here, the run's job writes it (with the same actor) before it
    /// writes any file; if the job cannot either (its last attempt, or more than 6 days after the request), the run
    /// fails without exporting.
    pub async fn request(
        &self,
        actor: Actor,
        tenant: TenantId,
        reason: &str,
    ) -> Result<TenantExport, Error> {
        // Khách phải tồn tại.
        self.registry.tenant(tenant).await?;
        // Unique index một phần (mỗi khách một lượt chưa xong) chặn lần xin thứ hai cùng lúc: bên thua đọc lại lượt
        // của bên thắng. Lượt đó có thể vừa xong giữa hai câu: thử lại (vài lần là đủ).
        let mut tries = 0;
        let (transaction, row) = loop {
            tries += 1;
            if let Some(busy) = self.unfinished(tenant).await? {
                return Ok(busy.into());
            }
            // Lượt xuất và job của nó phải commit cùng nhau; bảng job của kernel có `tenant_id` nhưng ở đây là job của
            // database điều khiển, không của khách — handle một khách sẽ từ chối câu chèn job. Dòng của lượt vẫn mang
            // `tenant_id` của khách (cột khai trong `new_row`).
            let plane = self.plane();
            let transaction = plane
                .all_tenants("export request: the row and its control-database job commit together")
                .begin_write()
                .await?;
            let row = new_row(actor, tenant, reason);
            match transaction.insert(row.clone()).exec().await {
                Ok(_) => break (transaction, row),
                Err(error) if tries < 3 && crate::db::is_unique_violation(&error) => {
                    transaction.rollback().await?;
                }
                Err(error) => return Err(error),
            }
        };
        self.jobs
            .enqueue_database(
                &transaction,
                &ExportTenant { export_id: row.id, requested_by: Some(actor.into()) },
                EnqueueOptions { max_attempts: Some(EXPORT_ATTEMPTS), ..EnqueueOptions::default() },
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant, export_id = %row.id, reason, "tenant export requested");
        // Lượt đã tạo: ghi event lỗi thì job ghi bù (trước khi ghi file), nên không làm hỏng lần xin.
        if let Err(error) = self.record_requested(tenant, actor, &row).await {
            tracing::warn!(export_id = %row.id, error = %error, "export request event deferred to the job");
        }
        Ok(row.into())
    }

    /// The unfinished (`pending` / `running`) export of tenant `tenant`, read on the write connection (a request just
    /// made may not be on the read replica yet).
    async fn unfinished(&self, tenant: TenantId) -> Result<Option<ExportRow>, Error> {
        self.plane()
            .tenant(tenant)
            .read_latest()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .one()
            .await
    }

    /// Records `kernel.tenant_export_requested` for export `row` exactly once (fixed event id, as
    /// [`record_cancelled`](Self::record_cancelled) does), as `actor`, the person who asked for the run.
    async fn record_requested(
        &self,
        tenant: TenantId,
        actor: Actor,
        row: &ExportRow,
    ) -> Result<(), Error> {
        let event = ExportRequested { export_id: row.id, reason: &row.reason };
        let id = event_id(<ExportRequested<'_> as Event>::NAME, row.id, row.created_at);
        self.record_with_id(tenant, actor, row.id, &event, id).await
    }

    /// Writes an event to the outbox of tenant `tenant` itself (the tenant's database may differ from the
    /// control database, so this is a separate transaction, after the export row has committed).
    async fn record<E: Event + Sync>(
        &self,
        tenant: TenantId,
        actor: Actor,
        export_id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        // Khách đang dời: event ghi bây giờ rơi vào nguồn cũ (đã chép xong) và mất — báo `tenant_moving`.
        let context = self.tenant_not_moving(tenant).await?;
        let subject = Some(format!("kernel.tenant_export:{export_id}"));
        self.outbox
            .record(
                &crate::db::Raw::of(context.database().write()),
                &context,
                actor,
                subject,
                event,
            )
            .await
    }

    /// Cancels export `id` of tenant `tenant` while it is `pending` or `running`: a queued export never
    /// starts, a running one stops within a few seconds and its partial file is deleted. Only the person
    /// who asked for it can, or platform staff (`operator`): a tenant administrator cannot stop an export
    /// platform staff or the system asked for (a legal request, a canceled subscription). An export already
    /// cancelled is returned as it is; a finished one gives 409 `kernel.export_not_cancellable`.
    pub async fn cancel(
        &self,
        actor: Actor,
        operator: bool,
        tenant: TenantId,
        id: Uuid,
    ) -> Result<TenantExport, Error> {
        // Đọc ở kết nối ghi: ngay sau khi xin xuất, bản sao chỉ đọc có thể chưa thấy lượt này.
        let row = self.find_on(tenant, id, true).await?;
        if !operator && (actor.user_id.is_none() || row.requested_by != actor.user_id) {
            return Err(export_not_yours());
        }
        if row.status == "cancelled" {
            self.record_cancelled(tenant, actor, &row).await?;
            return Ok(row.into());
        }
        // Trước khi đổi trạng thái: event huỷ không ghi được khi khách đang dời (rơi vào nguồn cũ).
        self.tenant_not_moving(tenant).await?;
        // Đổi trạng thái có điều kiện: job vừa xong (`ready`) giữa lúc đọc và lúc ghi thì không đè lên.
        // `expires_at`: sau một giờ (đủ để lượt đang chạy thấy bị huỷ và dừng), bước dọn xoá file còn sót.
        let write = self.plane().tenant(tenant).begin_write().await?;
        let changed = write
            .update::<ExportRow>()
            .set(ExportRow::STATUS, "cancelled".to_owned())
            .set(ExportRow::EXPIRES_AT, Some(now() + SignedDuration::from_hours(1)))
            .set(ExportRow::UPDATED_AT, now())
            .filter(ExportRow::ID.eq(id))
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .exec()
            .await?;
        write.commit().await?;
        let row = self.find_on(tenant, id, true).await?;
        if changed == 0 && row.status != "cancelled" {
            return Err(export_not_cancellable(&row.status));
        }
        if changed > 0 {
            tracing::info!(tenant_id = %tenant, export_id = %id, "tenant export cancelled");
        }
        self.record_cancelled(tenant, actor, &row).await?;
        Ok(row.into())
    }

    /// Records `kernel.tenant_export_cancelled` for cancelled export `row` exactly once. The status change (control
    /// database) and the event (the tenant's database) are separate transactions: if writing the event failed,
    /// cancelling again writes it then. The event id is derived from the export and the moment it was cancelled,
    /// so concurrent or repeated cancels write it once.
    //
    // Chỉ ghi bù trong một ngày sau lúc huỷ: event đã giao bị xoá sau 7 ngày, ghi lại sau đó sẽ thành bản trùng.
    async fn record_cancelled(
        &self,
        tenant: TenantId,
        actor: Actor,
        row: &ExportRow,
    ) -> Result<(), Error> {
        if row.updated_at < now() - SignedDuration::from_hours(24) {
            return Ok(());
        }
        let event = ExportCancelled { export_id: row.id };
        let id = event_id(ExportCancelled::NAME, row.id, row.updated_at);
        self.record_with_id(tenant, actor, row.id, &event, id).await
    }

    /// Like [`record`](Self::record) with the fixed event id `id`: written once, however often it is called.
    async fn record_with_id<E: Event + Sync>(
        &self,
        tenant: TenantId,
        actor: Actor,
        export_id: Uuid,
        event: &E,
        id: Uuid,
    ) -> Result<(), Error> {
        // Khách đang dời: event ghi bây giờ rơi vào nguồn cũ (đã chép xong) và mất — báo `tenant_moving`.
        let context = self.tenant_not_moving(tenant).await?;
        let subject = Some(format!("kernel.tenant_export:{export_id}"));
        self.outbox
            .record_once(
                &crate::db::Raw::of(context.database().write()),
                &context,
                actor,
                subject,
                event,
                id,
            )
            .await
    }

    /// Export `id` of tenant `tenant`.
    pub async fn get(&self, tenant: TenantId, id: Uuid) -> Result<TenantExport, Error> {
        Ok(self.find(tenant, id).await?.into())
    }

    async fn find(&self, tenant: TenantId, id: Uuid) -> Result<ExportRow, Error> {
        self.find_on(tenant, id, false).await
    }

    /// Like [`find`](Self::find), on the write connection when `fresh` (to read what was just written).
    async fn find_on(&self, tenant: TenantId, id: Uuid, fresh: bool) -> Result<ExportRow, Error> {
        // `fresh`: đọc bản vừa commit (ngay sau khi ghi, bản sao chỉ đọc có thể chưa thấy).
        let handle = self.plane();
        let handle = handle.tenant(tenant);
        let row = if fresh {
            handle.read_latest().find::<ExportRow>().filter(ExportRow::ID.eq(id)).one().await?
        } else {
            handle.read().find::<ExportRow>().filter(ExportRow::ID.eq(id)).one().await?
        };
        row.ok_or_else(|| export_not_found(id))
    }

    /// The exports of tenant `tenant`, newest first (at most 50).
    pub async fn list(&self, tenant: TenantId) -> Result<Vec<TenantExport>, Error> {
        let rows = self
            .plane()
            .tenant(tenant)
            .read()
            .find::<ExportRow>()
            .order_desc(ExportRow::ID)
            .limit(50)
            .all()
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// One page of tenant `tenant`'s exports, newest first unless `order=asc`, keyset in the database on the
    /// index `(tenant_id, id)`.
    pub(crate) async fn page(
        &self,
        tenant: TenantId,
        page: &crate::pagination::PageRequest,
    ) -> Result<crate::pagination::Page<TenantExport>, Error> {
        let rows = self
            .plane()
            .tenant(tenant)
            .read()
            .find::<ExportRow>()
            .page(ExportRow::ID, page)
            .await?;
        Ok(rows.map(Into::into))
    }

    fn store(&self, tenant: &TenantContext) -> Result<TenantStorage, Error> {
        let shared = self.registry.shared_storage().ok_or_else(|| {
            Error::unavailable(
                "kernel.export_storage_unavailable",
                "Exports need file storage; the `files` module is not installed.",
            )
        })?;
        Ok(TenantStorage::new(shared, tenant))
    }

    /// Sets the fields of export `id` of tenant `tenant` that `change` names, and `updated_at`.
    async fn set(&self, tenant: TenantId, id: Uuid, change: Change) -> Result<(), Error> {
        let write = self.plane().tenant(tenant).begin_write().await?;
        let mut update = write
            .update::<ExportRow>()
            .set(ExportRow::UPDATED_AT, now())
            .filter(ExportRow::ID.eq(id));
        match change {
            Change::Link { hash, expires_at } => {
                update = update
                    .set(ExportRow::LINK_HASH, Some(hash))
                    .set(ExportRow::LINK_EXPIRES_AT, Some(expires_at));
            }
            Change::ForgetFile => update = update.set(ExportRow::EXPIRES_AT, None),
            Change::Expire => {
                update = update
                    .set(ExportRow::STATUS, "expired".to_owned())
                    .set(ExportRow::LINK_HASH, None);
            }
        }
        update.exec().await?;
        write.commit().await
    }

    /// A download link that needs no sign-in for export `id` (24 hours, replaces the old link); `actor` is
    /// written to the audit of the tenant.
    pub async fn link(
        &self,
        actor: Actor,
        tenant: TenantId,
        id: Uuid,
    ) -> Result<TenantExportLink, Error> {
        let row = self.find(tenant, id).await?;
        if row.status != "ready" {
            return Err(export_not_ready(&row.status));
        }
        // Trước khi đổi link: event `link_created` không ghi được khi khách đang dời.
        self.tenant_not_moving(tenant).await?;
        let raw = crate::secret::random_token(32)?;
        let expires_at = now() + SignedDuration::from_hours(LINK_HOURS);
        let hash = crate::secret::sha256(&raw);
        self.set(tenant, id, Change::Link { hash, expires_at }).await?;
        self.record(tenant, actor, id, &ExportAccessed { export_id: id, via: "link_created" })
            .await?;
        Ok(TenantExportLink {
            url: format!("{}/kernel/exports/download?token={id}.{raw}", crate::http::API_PREFIX),
            expires_at,
        })
    }

    /// Content of export `id` of tenant `tenant` (the caller's permission has already been checked);
    /// `actor` is written to the tenant's audit.
    pub(crate) async fn content(
        &self,
        actor: Actor,
        tenant: TenantId,
        id: Uuid,
    ) -> Result<Response, Error> {
        let row = self.find(tenant, id).await?;
        let response = self.stream(&row).await?;
        self.record(tenant, actor, id, &ExportAccessed { export_id: id, via: "download" }).await?;
        Ok(response)
    }

    /// Content by the link's token (`<id>.<raw part>`). Wrong, expired or replaced: 404 as if it did not exist. For a
    /// request from the web origin of tenant `origin`'s verified domain, a link to another tenant's export answers like
    /// a wrong link.
    pub(crate) async fn content_by_token_for(
        &self,
        token: &str,
        origin: Option<TenantId>,
    ) -> Result<Response, Error> {
        let missing = || export_link_invalid();
        let (id, raw) = token.split_once('.').ok_or_else(missing)?;
        let id = Uuid::parse_str(id).map_err(|_| missing())?;
        // Chưa biết khách của link (mã nằm trong token): tra theo id trên mọi khách, rồi so khách với origin.
        let row = self
            .plane()
            .all_tenants("export download link: the tenant is found from the export")
            .read()
            .find::<ExportRow>()
            .filter(ExportRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(missing)?;
        let valid = row.link_hash.as_deref() == Some(crate::secret::sha256(raw).as_str())
            && row.link_expires_at.is_some_and(|until| until > now())
            && origin.is_none_or(|owner| owner.as_uuid() == row.tenant_id.as_uuid());
        if !valid {
            return Err(missing());
        }
        let response = self.stream(&row).await?;
        // Link không mang người dùng: bên tạo link đã ghi ở `link_created`.
        let event = ExportAccessed { export_id: row.id, via: "link" };
        self.record(TenantId::from_uuid(row.tenant_id.as_uuid()), Actor::system(), row.id, &event)
            .await?;
        Ok(response)
    }

    async fn stream(&self, row: &ExportRow) -> Result<Response, Error> {
        if row.status != "ready" {
            return Err(export_not_ready(&row.status));
        }
        let tenant = self.registry.tenant(TenantId::from_uuid(row.tenant_id.as_uuid())).await?;
        let stored = self
            .store(&tenant)?
            .get(&key(row.id))
            .await?
            .ok_or_else(|| export_not_ready("expired"))?;
        let name = format!("tenant-{}-{}.jsonl", tenant.slug(), row.created_at.format("%Y%m%d"));
        let mut response = Body::from_stream(stored.content).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(stored.size));
        let disposition =
            crate::http::content_disposition(crate::http::Disposition::Attachment, &name);
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            headers.insert(header::CONTENT_DISPOSITION, value);
        }
        Ok(response)
    }

    /// Deletes the files of exports past their retention; returns the number of exports cleaned. Also fails runs
    /// still unfinished [`STALE_AFTER`] after they were asked for: their job ended without marking them (the worker
    /// stopped right before `gave_up` ran), and an unfinished run blocks every new request of the tenant.
    pub(crate) async fn clean(&self, at: Timestamp) -> Result<usize, Error> {
        // Quét mọi khách: việc dọn theo thời gian, không theo một khách.
        let plane = self.plane();
        let sweep = plane.all_tenants("clean up the exports of every tenant");
        // Lượt chưa xong quá lâu: job đã hết (lượt chạy sớm nhất cũng đã thất bại sau `REQUESTED_EVENT_WINDOW`).
        let write = sweep.begin_write().await?;
        write
            .update::<ExportRow>()
            .set(ExportRow::STATUS, "failed".to_owned())
            .set(
                ExportRow::ERROR,
                Some("the export job stopped without finishing; request a new export".to_owned()),
            )
            .set(ExportRow::UPDATED_AT, at)
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .filter(ExportRow::CREATED_AT.lt(at - STALE_AFTER))
            .exec()
            .await?;
        write.commit().await?;
        // Lượt vừa đặt `failed` có thể còn file dở của lần chạy đã chết: đọc lại SAU lệnh cập nhật và chỉ xoá lượt thật sự
        // `failed` (một lượt xong `ready` giữa chừng không bị xoá file). Lỗi xoá chỉ ghi log.
        let stale = sweep
            .read_latest()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("failed".to_owned()))
            .filter(ExportRow::UPDATED_AT.eq(at))
            .filter(ExportRow::CREATED_AT.lt(at - STALE_AFTER))
            .limit(200)
            .all()
            .await?;
        for row in &stale {
            self.discard_file(TenantId::from_uuid(row.tenant_id.as_uuid()), row.id).await;
        }
        // Lượt đã huỷ: xoá file có thể còn sót (worker dừng giữa chừng, xoá lỗi), một lần.
        let cancelled = sweep
            .read()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("cancelled".to_owned()))
            .filter(ExportRow::EXPIRES_AT.lte(Some(at)))
            .limit(200)
            .all()
            .await?;
        for row in &cancelled {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if let Ok(context) = self.registry.tenant(tenant).await
                && let Err(error) = self.store(&context)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete a cancelled export");
                continue;
            }
            self.set(tenant, row.id, Change::ForgetFile).await?;
        }
        let due = sweep
            .read()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("ready".to_owned()))
            .filter(ExportRow::EXPIRES_AT.lte(Some(at)))
            .limit(200)
            .all()
            .await?;
        for row in &due {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if let Ok(context) = self.registry.tenant(tenant).await
                && let Err(error) = self.store(&context)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete an expired export");
                continue;
            }
            self.set(tenant, row.id, Change::Expire).await?;
        }
        Ok(due.len())
    }
}

/// What [`TenantExports::set`] changes on an export row.
enum Change {
    /// A new download link.
    Link { hash: String, expires_at: Timestamp },
    /// The file is gone (a cancelled export's leftovers cleaned): nothing to clean again.
    ForgetFile,
    /// The retention ended and the file was deleted.
    Expire,
}

/// A new `pending` export of tenant `tenant`.
fn new_row(actor: Actor, tenant: TenantId, reason: &str) -> ExportRow {
    let at = now();
    ExportRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant),
        status: "pending".to_owned(),
        reason: reason.to_owned(),
        requested_by: actor.user_id,
        tables: "[]".to_owned(),
        size: None,
        error: None,
        link_hash: None,
        link_expires_at: None,
        expires_at: None,
        created_at: at,
        updated_at: at,
    }
}

fn key(id: Uuid) -> String {
    format!("exports/{id}.jsonl")
}

pub(crate) fn export_not_found(id: Uuid) -> Error {
    Error::not_found("kernel.export_not_found", "There is no data export `{id}` of this tenant.")
        .with_param("id", id)
}

fn export_not_yours() -> Error {
    Error::forbidden(
        "kernel.export_not_yours",
        "Only the person who asked for this data export, or platform staff, can cancel it.",
    )
}

fn export_not_cancellable(status: &str) -> Error {
    Error::conflict(
        "kernel.export_not_cancellable",
        "The data export is `{status}`: only a `pending` or `running` export can be cancelled.",
    )
    .with_param("status", status.to_owned())
}

fn export_not_ready(status: &str) -> Error {
    Error::conflict(
        "kernel.export_not_ready",
        "The data export is `{status}`: only a `ready` export can be downloaded.",
    )
    .with_param("status", status.to_owned())
}

fn export_link_invalid() -> Error {
    Error::not_found(
        "kernel.export_link_invalid",
        "This download link is wrong, was replaced by a newer one, or has expired. Ask for a new \
         link.",
    )
}

/// Runner of the job `kernel.clean_exports`.
pub(crate) struct CleanRunner(pub(crate) Arc<TenantExports>);

#[async_trait::async_trait]
impl JobHandler for CleanRunner {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.clean(now()).await.map(|_| ())
    }
}

pub(crate) fn schedule() -> crate::job::Schedule {
    crate::job::Schedule::new(CLEAN_EXPORTS, CLEAN_EXPORTS, std::time::Duration::from_secs(86_400))
        .on_control_only()
}

mod format;
mod rest;
mod run;
mod schema;
pub(crate) use rest::{routes, tools};
pub(crate) use run::ExportRunner;
pub(crate) use schema::{AddTenantExportUnfinished, CreateTenantExports};
