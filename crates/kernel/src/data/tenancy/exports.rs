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
use crate::migration::prelude::{
    DbErr, Index, MigrationName, MigrationTrait, SchemaManager, Table,
};
use crate::migration::schema;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use sea_orm::entity::prelude::*;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{DatabaseRegistry, TenantContext, TenantId, errors};
use crate::access::{Permission, Principal, Risk};
use crate::config::Setting;
use crate::error::Error;
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use crate::response::{Created, Data, Problem};
use crate::storage::{Storage, TenantStorage};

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
pub(crate) const TENANT_EXPORT_REQUESTED: EventInfo = EventInfo::new(
    "kernel.tenant_export_requested",
    "An export of all the data of the tenant was requested (`export_id`, `reason`).",
);
pub(crate) const TENANT_EXPORT_ACCESSED: EventInfo = EventInfo::new(
    "kernel.tenant_export_accessed",
    "A data export of the tenant was downloaded or got a download link (`export_id`, `via`: \
     `download`, `link_created` or `link`).",
);

#[derive(Debug, Serialize)]
struct ExportRequested<'a> {
    export_id: Uuid,
    reason: &'a str,
}

impl Event for ExportRequested<'_> {
    const NAME: &'static str = "kernel.tenant_export_requested";
}

pub(crate) const TENANT_EXPORT_CANCELLED: EventInfo = EventInfo::new(
    "kernel.tenant_export_cancelled",
    "A data export of the tenant was cancelled before it was ready (`export_id`).",
);

#[derive(Debug, Serialize)]
struct ExportCancelled {
    export_id: Uuid,
}

impl Event for ExportCancelled {
    const NAME: &'static str = "kernel.tenant_export_cancelled";
}

/// Runs of the export job: a failed run is retried until the last one, which marks the export `failed`.
const EXPORT_ATTEMPTS: i32 = 3;

/// How often a running export checks whether it was cancelled.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Serialize)]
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

mod entity {
    //! The `kernel_tenant_exports` table (control plane).
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_tenant_exports")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        /// `pending`, `running`, `ready`, `failed`, `expired`.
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

    impl ActiveModelBehavior for ActiveModel {}
}

use entity::{Column, Entity, Model};

/// The `kernel_tenant_exports` table.
pub(crate) struct CreateTenantExports;

impl MigrationName for CreateTenantExports {
    fn name(&self) -> &str {
        "m0015_create_tenant_exports"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateTenantExports {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("kernel_tenant_exports")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("status", 16))
                    .col(schema::string_len("reason", 32))
                    .col(schema::uuid_null("requested_by"))
                    .col(schema::text("tables"))
                    .col(schema::big_integer_null("size"))
                    .col(schema::text_null("error"))
                    .col(schema::string_len_null("link_hash", 64))
                    .col(schema::timestamp_with_time_zone_null("link_expires_at"))
                    .col(schema::timestamp_with_time_zone_null("expires_at"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .to_owned(),
            )
            .await?;
        for (name, columns) in [
            ("kernel_tenant_exports_tenant_idx", &["tenant_id", "id"][..]),
            ("kernel_tenant_exports_expiry_idx", &["status", "expires_at"][..]),
        ] {
            let mut index = Index::create();
            index.name(name).table("kernel_tenant_exports");
            for column in columns {
                index.col(*column);
            }
            manager.create_index(index.to_owned()).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("kernel_tenant_exports").to_owned()).await
    }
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

impl From<Model> for TenantExport {
    fn from(row: Model) -> Self {
        TenantExport {
            id: row.id,
            tenant_id: row.tenant_id,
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
}

impl Job for ExportTenant {
    const KIND: &'static str = EXPORT_TENANT;
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Id of the `kernel.tenant_export_cancelled` event of cancelled export `row`: a UUIDv7 at the moment of the
/// cancel (`updated_at`, ordered like other events), whose random part is taken from the export id — the same
/// export cancelled at the same moment always gives the same id.
fn cancel_event_id(row: &Model) -> Uuid {
    let millis = u64::try_from(row.updated_at.as_unix_millis()).unwrap_or(0);
    let digest = <sha2::Sha256 as sha2::Digest>::digest(row.id.as_bytes());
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

    /// Requests an export of tenant `tenant`'s data (`reason`: `manual`, `subscription_canceled`). If a run is
    /// already unfinished it returns that run and queues no more.
    pub async fn request(
        &self,
        actor: Actor,
        tenant: TenantId,
        reason: &str,
    ) -> Result<TenantExport, Error> {
        // Khách phải tồn tại.
        self.registry.tenant(tenant).await?;
        let transaction = self.control().begin_write().await?;
        let busy = Entity::find()
            .filter(Column::TenantId.eq(tenant.as_uuid()))
            .filter(Column::Status.is_in(["pending", "running"]))
            .one(&transaction)
            .await?;
        if let Some(busy) = busy {
            return Ok(busy.into());
        }
        let at = now();
        let row = entity::ActiveModel {
            id: Set(Uuid::now_v7()),
            tenant_id: Set(tenant.as_uuid()),
            status: Set("pending".to_owned()),
            reason: Set(reason.to_owned()),
            requested_by: Set(actor.user_id),
            tables: Set("[]".to_owned()),
            size: Set(None),
            error: Set(None),
            link_hash: Set(None),
            link_expires_at: Set(None),
            expires_at: Set(None),
            created_at: Set(at),
            updated_at: Set(at),
        }
        .insert(&transaction)
        .await?;
        self.jobs
            .enqueue_database(
                &crate::db::Raw::of(&transaction),
                &ExportTenant { export_id: row.id },
                EnqueueOptions { max_attempts: Some(EXPORT_ATTEMPTS), ..EnqueueOptions::default() },
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant, export_id = %row.id, reason, "tenant export requested");
        let event = ExportRequested { export_id: row.id, reason };
        self.record(tenant, actor, row.id, &event).await?;
        Ok(row.into())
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
        let context = self.registry.tenant(tenant).await?;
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
        // Đổi trạng thái có điều kiện: job vừa xong (`ready`) giữa lúc đọc và lúc ghi thì không đè lên.
        // `expires_at`: sau một giờ (đủ để lượt đang chạy thấy bị huỷ và dừng), bước dọn xoá file còn sót.
        let changed = Entity::update_many()
            .col_expr(Column::Status, Expr::value("cancelled"))
            .col_expr(Column::ExpiresAt, Expr::value(Some(now() + SignedDuration::from_hours(1))))
            .col_expr(Column::UpdatedAt, Expr::value(now()))
            .filter(Column::Id.eq(id))
            .filter(Column::TenantId.eq(tenant.as_uuid()))
            .filter(Column::Status.is_in(["pending", "running"]))
            .exec(self.control().write())
            .await?;
        let row = self.find_on(tenant, id, true).await?;
        if changed.rows_affected == 0 && row.status != "cancelled" {
            return Err(export_not_cancellable(&row.status));
        }
        if changed.rows_affected > 0 {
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
        row: &Model,
    ) -> Result<(), Error> {
        if row.updated_at < now() - SignedDuration::from_hours(24) {
            return Ok(());
        }
        let context = self.registry.tenant(tenant).await?;
        let subject = Some(format!("kernel.tenant_export:{}", row.id));
        let event = ExportCancelled { export_id: row.id };
        let event_id = cancel_event_id(row);
        self.outbox
            .record_once(
                &crate::db::Raw::of(context.database().write()),
                &context,
                actor,
                subject,
                &event,
                event_id,
            )
            .await
    }

    /// Whether export `id` was cancelled (read errors count as "not cancelled": the next check retries).
    async fn was_cancelled(&self, id: Uuid) -> bool {
        matches!(
            Entity::find_by_id(id).one(self.control().write()).await,
            Ok(Some(row)) if row.status == "cancelled"
        )
    }

    /// Ends running export `id` with `edit`, unless it was cancelled meanwhile (`false`).
    async fn finish_running(
        &self,
        id: Uuid,
        edit: impl FnOnce(sea_orm::UpdateMany<Entity>) -> sea_orm::UpdateMany<Entity>,
    ) -> Result<bool, Error> {
        let changed = edit(Entity::update_many())
            .col_expr(Column::UpdatedAt, Expr::value(now()))
            .filter(Column::Id.eq(id))
            .filter(Column::Status.eq("running"))
            .exec(self.control().write())
            .await?;
        Ok(changed.rows_affected > 0)
    }

    /// Deletes the (partial) file of a cancelled export; a failure is only logged.
    async fn discard_file(&self, tenant: TenantId, id: Uuid) {
        let deleted = match self.registry.tenant(tenant).await {
            Ok(context) => match self.store(&context) {
                Ok(store) => store.delete(&key(id)).await,
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        if let Err(error) = deleted {
            tracing::warn!(export_id = %id, error = %error, "file of a cancelled export not deleted");
        }
    }

    /// Export `id` of tenant `tenant`.
    pub async fn get(&self, tenant: TenantId, id: Uuid) -> Result<TenantExport, Error> {
        Ok(self.find(tenant, id).await?.into())
    }

    async fn find(&self, tenant: TenantId, id: Uuid) -> Result<Model, Error> {
        self.find_on(tenant, id, false).await
    }

    /// Like [`find`](Self::find), on the write connection when `fresh` (to read what was just written).
    async fn find_on(&self, tenant: TenantId, id: Uuid, fresh: bool) -> Result<Model, Error> {
        let select = Entity::find_by_id(id).filter(Column::TenantId.eq(tenant.as_uuid()));
        let row = if fresh {
            select.one(self.control().write()).await?
        } else {
            select.one(self.control().read()).await?
        };
        row.ok_or_else(|| export_not_found(id))
    }

    /// The exports of tenant `tenant`, newest first (at most 50).
    pub async fn list(&self, tenant: TenantId) -> Result<Vec<TenantExport>, Error> {
        let rows = Entity::find()
            .filter(Column::TenantId.eq(tenant.as_uuid()))
            .order_by_desc(Column::Id)
            .limit(50)
            .all(self.control().read())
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
        let select = Entity::find().filter(Column::TenantId.eq(tenant.as_uuid()));
        let rows = crate::pagination::fetch_page(
            select,
            Column::Id,
            |row| row.id,
            page,
            self.control().read(),
        )
        .await?;
        Ok(rows.map(Into::into))
    }

    /// Runs export `id` (job run `attempt`, from 1): writes the file to the tenant's store, then `ready`. A failed
    /// run keeps the export `running` with its `error` and lets the job retry; the last run marks it `failed`.
    async fn run(&self, id: Uuid, attempt: i32) -> Result<(), Error> {
        let Some(row) = Entity::find_by_id(id).one(self.control().write()).await? else {
            return Ok(());
        };
        let tenant = TenantId::from_uuid(row.tenant_id);
        if row.status == "cancelled" {
            // Lần chạy trước có thể đã ghi xong file rồi worker dừng: xoá lại (xoá thứ không có cũng không sao).
            self.discard_file(tenant, id).await;
            return Ok(());
        }
        if !["pending", "running"].contains(&row.status.as_str()) {
            return Ok(());
        }
        let started = Entity::update_many()
            .col_expr(Column::Status, Expr::value("running"))
            .col_expr(Column::UpdatedAt, Expr::value(now()))
            .filter(Column::Id.eq(id))
            .filter(Column::Status.is_in(["pending", "running"]))
            .exec(self.control().write())
            .await?;
        if started.rows_affected == 0 {
            // Bị huỷ giữa lúc đọc và lúc bắt đầu.
            return Ok(());
        }
        // `select!`: ghi file và vòng kiểm "đã bị huỷ chưa" chạy song song; huỷ thì bỏ (drop) việc ghi.
        let cancelled = async {
            loop {
                tokio::time::sleep(CANCEL_POLL).await;
                if self.was_cancelled(id).await {
                    return;
                }
            }
        };
        let written = tokio::select! {
            written = self.write_file(tenant, id) => Some(written),
            () = cancelled => None,
        };
        let Some(written) = written else {
            self.discard_file(tenant, id).await;
            tracing::info!(tenant_id = %tenant, export_id = %id, "tenant export stopped: cancelled");
            return Ok(());
        };
        match written {
            Ok((tables, size)) => {
                let expires = now() + self.retention;
                let tables = serde_json::to_string(&tables).map_err(Error::internal)?;
                let ready = self
                    .finish_running(id, |update| {
                        update
                            .col_expr(Column::Status, Expr::value("ready"))
                            .col_expr(Column::Tables, Expr::value(tables))
                            .col_expr(Column::Size, Expr::value(Some(size)))
                            .col_expr(Column::ExpiresAt, Expr::value(Some(expires)))
                            .col_expr(Column::Error, Expr::value(Option::<String>::None))
                    })
                    .await?;
                if !ready {
                    // Không còn `running`: bị huỷ thì xoá file; còn lại là một lần chạy khác của cùng job đã
                    // kết thúc lượt này (file của nó là file thật, không được xoá).
                    if self.was_cancelled(id).await {
                        self.discard_file(tenant, id).await;
                    }
                    return Ok(());
                }
                tracing::info!(tenant_id = %tenant, export_id = %id, size, "tenant export ready");
                Ok(())
            }
            Err(error) => {
                let message: String = error.to_string().chars().take(2000).collect();
                // Còn lượt thử: giữ `running` (lần chạy lại tiếp tục được), chỉ ghi lỗi để người xem thấy. Trước
                // đây đặt `failed` ngay, nên lần chạy lại của job thấy `failed` và không làm gì dù còn 2 lượt.
                let last = attempt >= EXPORT_ATTEMPTS;
                let still_running = self
                    .finish_running(id, |update| {
                        let update = update.col_expr(Column::Error, Expr::value(Some(message)));
                        if last {
                            update.col_expr(Column::Status, Expr::value("failed"))
                        } else {
                            update
                        }
                    })
                    .await?;
                // Đã bị huỷ: không phải lỗi, không chạy lại.
                if still_running { Err(error) } else { Ok(()) }
            }
        }
    }

    /// Writes the JSON Lines file of tenant `tenant`; returns the row count per table and the file size.
    async fn write_file(
        &self,
        tenant: TenantId,
        id: Uuid,
    ) -> Result<(Vec<super::moves::TenantTableRows>, i64), Error> {
        let context = self.registry.tenant(tenant).await?;
        let store = self.store(&context)?;
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let database = context.database().clone();
        let tables =
            crate::transfer::TenantTables::read(&database, &database, &modules, &control_plane)
                .await
                .map_err(|error| Error::internal(error.to_string()))?;
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let header = serde_json::json!({
            "format": "autoxide-tenant-export",
            "version": 1,
            "tenant_id": tenant,
            "created_at": now(),
        });
        let mut first = serde_json::to_vec(&header).map_err(Error::internal)?;
        first.push(b'\n');
        sender.send(Ok(bytes::Bytes::from(first))).await.map_err(Error::internal)?;
        // `unfold`: biến đầu nhận của kênh thành luồng byte cho nơi lưu đọc dần.
        let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        let key = key(id);
        let producer = async move {
            let result = tables.export(&database, tenant, &sender).await;
            if let Err(error) = &result {
                let _ = sender.send(Err(Error::internal(error.to_string()))).await;
            }
            // Đóng kênh: nơi lưu biết đã hết nội dung.
            drop(sender);
            result
        };
        let (stored, exported) = tokio::join!(store.put(&key, Box::pin(stream)), producer);
        let exported = exported.map_err(|error| Error::internal(error.to_string()))?;
        let size = stored?;
        let tables = exported
            .into_iter()
            .map(|table| super::moves::TenantTableRows { table: table.table, rows: table.rows })
            .collect();
        Ok((tables, i64::try_from(size).unwrap_or(i64::MAX)))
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

    async fn set(
        &self,
        id: Uuid,
        edit: impl FnOnce(&mut entity::ActiveModel),
    ) -> Result<(), Error> {
        let mut active = entity::ActiveModel { id: Set(id), ..Default::default() };
        edit(&mut active);
        active.updated_at = Set(now());
        active.update(self.control().write()).await?;
        Ok(())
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
        let raw = crate::secret::random_token(32)?;
        let expires_at = now() + SignedDuration::from_hours(LINK_HOURS);
        let hash = crate::secret::sha256(&raw);
        self.set(id, |active| {
            active.link_hash = Set(Some(hash));
            active.link_expires_at = Set(Some(expires_at));
        })
        .await?;
        self.record(tenant, actor, id, &ExportAccessed { export_id: id, via: "link_created" })
            .await?;
        Ok(TenantExportLink {
            url: format!("{}/kernel/exports/download?token={id}.{raw}", crate::http::API_PREFIX),
            expires_at,
        })
    }

    /// Content of export `id` of tenant `tenant` (the caller's permission has already been checked);
    /// `actor` is written to the tenant's audit.
    pub async fn content(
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

    /// Content by the link's token (`<id>.<raw part>`). Wrong, expired or replaced: 404 as if it did not exist.
    pub async fn content_by_token(&self, token: &str) -> Result<Response, Error> {
        self.content_by_token_for(token, None).await
    }

    /// Like [`TenantExports::content_by_token`], for a request from the web origin of tenant `origin`'s verified
    /// domain: a link to another tenant's export answers like a wrong link.
    pub(crate) async fn content_by_token_for(
        &self,
        token: &str,
        origin: Option<TenantId>,
    ) -> Result<Response, Error> {
        let missing = || export_link_invalid();
        let (id, raw) = token.split_once('.').ok_or_else(missing)?;
        let id = Uuid::parse_str(id).map_err(|_| missing())?;
        let row = Entity::find_by_id(id).one(self.control().read()).await?.ok_or_else(missing)?;
        let valid = row.link_hash.as_deref() == Some(crate::secret::sha256(raw).as_str())
            && row.link_expires_at.is_some_and(|until| until > now())
            && origin.is_none_or(|owner| owner.as_uuid() == row.tenant_id);
        if !valid {
            return Err(missing());
        }
        let response = self.stream(&row).await?;
        // Link không mang người dùng: bên tạo link đã ghi ở `link_created`.
        let event = ExportAccessed { export_id: row.id, via: "link" };
        self.record(TenantId::from_uuid(row.tenant_id), Actor::system(), row.id, &event).await?;
        Ok(response)
    }

    async fn stream(&self, row: &Model) -> Result<Response, Error> {
        if row.status != "ready" {
            return Err(export_not_ready(&row.status));
        }
        let tenant = self.registry.tenant(TenantId::from_uuid(row.tenant_id)).await?;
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

    /// Deletes the files of exports past their retention; returns the number of exports cleaned.
    pub(crate) async fn clean(&self, at: Timestamp) -> Result<usize, Error> {
        // Lượt đã huỷ: xoá file có thể còn sót (worker dừng giữa chừng, xoá lỗi), một lần.
        let cancelled = Entity::find()
            .filter(Column::Status.eq("cancelled"))
            .filter(Column::ExpiresAt.lte(at))
            .limit(200)
            .all(self.control().read())
            .await?;
        for row in &cancelled {
            if let Ok(tenant) = self.registry.tenant(TenantId::from_uuid(row.tenant_id)).await
                && let Err(error) = self.store(&tenant)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete a cancelled export");
                continue;
            }
            self.set(row.id, |active| active.expires_at = Set(None)).await?;
        }
        let due = Entity::find()
            .filter(Column::Status.eq("ready"))
            .filter(Column::ExpiresAt.lte(at))
            .limit(200)
            .all(self.control().read())
            .await?;
        for row in &due {
            if let Ok(tenant) = self.registry.tenant(TenantId::from_uuid(row.tenant_id)).await
                && let Err(error) = self.store(&tenant)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete an expired export");
                continue;
            }
            self.set(row.id, |active| {
                active.status = Set("expired".to_owned());
                active.link_hash = Set(None);
            })
            .await?;
        }
        Ok(due.len())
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

/// Runner of the job `kernel.export_tenant`.
pub(crate) struct ExportRunner(pub(crate) Arc<TenantExports>);

#[async_trait::async_trait]
impl JobHandler for ExportRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ExportTenant =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.run(payload.export_id, job.attempt).await
    }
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

mod rest;
pub(crate) use rest::{routes, tools};
