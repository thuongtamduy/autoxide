//! What blocks an erasure, and the copies of the tenant's data on placements other than its own.
//!
//! A move with `keep_source` leaves the tenant's rows at the old placement (a backup copy deleted later with
//! `purge`), and an aborted move whose target could not be cleaned leaves the rows copied there. Erasing only the
//! tenant's current placement would leave those copies behind, so an erasure deletes them too (every placement a
//! move of the tenant ever touched) and refuses to run while a move or a split / merge of the tenant is unfinished.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::delete_files;
use super::held::Erasing;
use crate::database::Database;
use crate::error::{Error, ErrorKind};
use crate::tenancy::TenantStatus;
use crate::tenancy::admin::{TenantAdmin, TenantRow, plane};
use crate::tenancy::{PlacementId, TenantId};
use crate::transfer::{TenantTables, same_database};

/// A copy of the tenant's data deleted at a placement other than its own (left by a move with `keep_source`, or
/// by an aborted move).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantErasedCopy {
    /// Name of the placement that kept the copy.
    #[schema(example = "old-db")]
    pub placement: String,
    /// Rows deleted there.
    pub rows: u64,
    /// Files deleted from the placement's own file storage.
    pub files: u64,
}

/// A move (`kernel_tenant_moves`) or a split / merge (`kernel_relocations`) of the tenant is unfinished.
pub(crate) fn tenant_erase_moving(run: Uuid) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tenant_erase_moving",
        "The tenant has an unfinished move or split / merge (`{run}`): its data may be on two placements. Finish \
         it (run it again) or abort it, then delete the tenant.",
    )
    .with_param("run", run.to_string())
}

/// The tenant is still being set up (`by`: the sandbox setup job, or a provisioning that stamped it recently), or another
/// party deletes it or a copy of its data.
pub(crate) fn tenant_erase_provisioning(by: &str) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tenant_erase_provisioning",
        "The tenant is still being set up, or its data is being deleted already ({by}). Delete it again once \
         that is over: a sandbox setup job stops as soon as it sees the tenant set aside; a provisioning or a \
         deletion that stopped half-way counts as over 10 minutes after it last made progress.",
    )
    .with_param("by", by)
}

/// A placement that keeps a copy of the tenant's data cannot be reached: nothing is deleted.
pub(crate) fn tenant_erase_copy_unreachable(placement: &str, error: &str) -> Error {
    Error::unavailable(
        "tenant_erase_copy_unreachable",
        "The placement `{placement}` still keeps a copy of the tenant's data and cannot be reached: {error}. \
         Nothing was deleted and the tenant stays suspended; fix the placement and delete the tenant again.",
    )
    .with_param("placement", placement)
    .with_param("error", error)
}

/// A placement holding a copy, opened: its database, the tenant-level tables there, its own file storage.
pub(super) struct CopyAt {
    id: Uuid,
    name: String,
    database: Database,
    tables: TenantTables,
    store: Option<std::sync::Arc<dyn crate::storage::Storage>>,
}

/// An unfinished run that tenant takes part in.
#[derive(Debug, Clone, Copy)]
pub(crate) enum UnfinishedRun {
    /// A move between placements (`kernel_tenant_moves`).
    Move(Uuid),
    /// A split / merge, as source or target (`kernel_relocations`).
    Relocation(Uuid),
}

/// Whether a split / merge that is only planned (it froze no tenant yet, they are served) counts as unfinished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waiting {
    Counts,
    /// For a tenant that is not served any more: such a run can only freeze active tenants, so it ends by itself. The new
    /// tenant of a split counts all the same: the run goes on without it.
    Ignored,
}

impl UnfinishedRun {
    pub(crate) fn id(self) -> Uuid {
        match self {
            UnfinishedRun::Move(id) | UnfinishedRun::Relocation(id) => id,
        }
    }
}

/// Locks the row of `tenant` (Postgres `FOR UPDATE`; a write transaction of SQLite holds the whole database) until the end
/// of the transaction of `control`, and returns the placement it is on; `None` when there is no such tenant.
pub(crate) async fn lock_placement_of<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<Option<Uuid>, Error> {
    let select = Query::select()
        .column(Alias::new("placement_id"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .lock_exclusive()
        .to_owned();
    let row = control.query_one(&select).await?;
    Ok(row.map(|row| row.try_get("", "placement_id")).transpose()?)
}

/// The status of `tenant`, read through `control`; `None` when there is no such tenant.
pub(crate) async fn status_of<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<Option<String>, Error> {
    let select = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .to_owned();
    let row = control.query_one(&select).await?;
    Ok(row.map(|row| row.try_get("", "status")).transpose()?)
}

/// The unfinished move, or split / merge (as source or target), of `tenant`, read through `connection` on the control
/// database: a connection that sees every committed row, or the write transaction that is about to act on the tenant
/// (erasing, provisioning), so the check and the write are one.
pub(crate) async fn unfinished_run<C: ConnectionTrait>(
    connection: &C,
    tenant: Uuid,
    waiting: Waiting,
) -> Result<Option<UnfinishedRun>, Error> {
    let moves = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_tenant_moves"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .and_where(Expr::col(Alias::new("state")).is_in(crate::tenancy::moves::UNFINISHED))
        .limit(1)
        .to_owned();
    if let Some(row) = connection.query_one(&moves).await? {
        return Ok(Some(UnfinishedRun::Move(row.try_get::<Uuid>("", "id")?)));
    }
    let relocations = Query::select()
        .columns(["id", "kind", "source_tenant_id", "state", "options"].map(Alias::new))
        .from(Alias::new("kernel_relocations"))
        .cond_where(
            sea_orm::Condition::any()
                .add(Expr::col(Alias::new("source_tenant_id")).eq(tenant))
                .add(Expr::col(Alias::new("target_tenant_id")).eq(tenant)),
        )
        .and_where(
            Expr::col(Alias::new("state")).is_in(crate::tenancy::relocate::RELOCATION_UNFINISHED),
        )
        .to_owned();
    for row in connection.query_all(&relocations).await? {
        let state: String = row.try_get("", "state")?;
        let options: String = row.try_get("", "options")?;
        let created = row.try_get::<Uuid>("", "source_tenant_id")? != tenant
            && row.try_get::<String>("", "kind")?
                == crate::tenancy::relocate::RelocationKind::Split.as_str();
        if waiting == Waiting::Counts
            || created
            || crate::tenancy::relocate::holds_tenants(&state, &options)?
        {
            return Ok(Some(UnfinishedRun::Relocation(row.try_get::<Uuid>("", "id")?)));
        }
    }
    Ok(None)
}

impl TenantAdmin {
    /// Tenant `row` (still `provisioning`) becomes `abandoned`, only if nobody changed its status meanwhile (and, with
    /// `wait_lease`, no provisioning holds its lease) and no run works on it; returns `row` with that status.
    /// Provisioning activates a tenant only from `provisioning`, so it can never activate it
    /// again; `abandoned` cannot be reopened by hand either (an erasure that stops midway leaves it erasable only).
    pub(super) async fn set_aside(
        &self,
        row: &TenantRow,
        wait_lease: bool,
    ) -> Result<TenantRow, Error> {
        let tx = plane(self.registry().control()).begin_write().await?;
        let mut update = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Abandoned.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, crate::time::Timestamp::now())
            .filter(TenantRow::ID.eq(row.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()));
        // Trong cùng câu lệnh: lượt dựng nhận lease ngay trước thì lần đổi hỏng; sau lần đổi thì lượt dựng không nhận
        // được lease (khách không còn `provisioning`), lượt đang giữ dừng ở lần làm mới kế tiếp.
        if wait_lease {
            let backend = tx.transaction.get_database_backend();
            update = update.filter(crate::db::Cond::wrap(crate::tenancy::lease::free(backend)?));
        }
        if update.exec().await? == 0 {
            // Một lượt dựng đang giữ lease (hay trạng thái vừa đổi): chưa bỏ dở được.
            return Err(tenant_erase_provisioning("provisioning"));
        }
        // Hỏi lại khi đã khoá dòng: từ lúc `row` được đọc, một lượt tách có thể đã lấy lại ID này cho khách mới của nó.
        if let Some(run) = unfinished_run(&tx.transaction, row.id, Waiting::Ignored).await? {
            return Err(tenant_erase_moving(run.id()));
        }
        // Còn khách con thì lần xoá bị từ chối: khách giữ nguyên trạng thái, không thành `abandoned` với con bên dưới.
        if super::held::has_children(&tx.transaction, row.id).await? {
            return Err(crate::tenancy::errors::tenant_has_children());
        }
        tx.commit().await?;
        self.registry().invalidate(TenantId::from_uuid(row.id));
        // Không đọc lại dòng: dòng bây giờ có thể đã là của khách mới đó, đang phục vụ.
        Ok(TenantRow { status: TenantStatus::Abandoned.as_str().to_owned(), ..row.clone() })
    }

    /// The tenant sandbox `tenant` copies; `None` when it is not a sandbox.
    pub(super) async fn sandbox_source(&self, tenant: Uuid) -> Result<Option<Uuid>, Error> {
        let control = self.registry().control().write();
        let select = Query::select()
            .column(Alias::new("sandbox_of"))
            .from(Alias::new("kernel_tenants"))
            .and_where(Expr::col(Alias::new("id")).eq(tenant))
            .to_owned();
        Ok(match control.query_one(&select).await? {
            Some(row) => row.try_get::<Option<Uuid>>("", "sandbox_of")?,
            None => None,
        })
    }

    /// The `kernel.sandbox_copy` job of sandbox `tenant` (a copy of `source`) not finished yet, if any.
    pub(super) async fn sandbox_copy_unfinished(
        &self,
        tenant: Uuid,
        source: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        // Job nằm ở hàng đợi `kernel` của khách gốc, ở database (placement) của khách gốc.
        let origin = self.row(&source.to_string()).await?;
        let database =
            self.registry().placement_database(PlacementId::from_uuid(origin.placement_id)).await?;
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new(crate::job::table_name("kernel")))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(source))
            .and_where(Expr::col(Alias::new("unique_key")).eq(format!("sandbox_copy:{tenant}")))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("failed_at")).is_null())
            .to_owned();
        match database.write().query_one(&select).await? {
            Some(row) => Ok(Some(row.try_get::<Uuid>("", "id")?)),
            None => Ok(None),
        }
    }

    /// The placements other than `current` that may still keep a copy of `tenant` (the source of a finished move
    /// with `keep_source` not purged yet, the target of an aborted move or a failed split whose copied rows could not be
    /// deleted),
    /// opened: database, tables and file storage, so that one that cannot be reached stops the erasure
    /// (`tenant_erase_copy_unreachable`) before anything is deleted. A placement on the same database as `live` is
    /// left out: the erasure itself cleans that database.
    pub(super) async fn copies(
        &self,
        tenant: Uuid,
        current: Uuid,
        live: &Database,
    ) -> Result<Vec<CopyAt>, Error> {
        let control = self.registry().control().write();
        let state = |state: &str| Expr::col(Alias::new("state")).eq(state);
        let select = Query::select()
            .columns([
                Alias::new("from_placement_id"),
                Alias::new("to_placement_id"),
                Alias::new("state"),
            ])
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
            .cond_where(
                sea_orm::Condition::any()
                    .add(state("done").and(Expr::col(Alias::new("keep_source")).eq(true)))
                    .add(state("aborted").and(Expr::col(Alias::new("error")).is_not_null())),
            )
            .to_owned();
        let mut ids: Vec<Uuid> = Vec::new();
        for row in control.query_all(&select).await? {
            let kept = row.try_get::<String>("", "state")? == "done";
            let id: Uuid =
                row.try_get("", if kept { "from_placement_id" } else { "to_placement_id" })?;
            if id != current && !ids.contains(&id) {
                ids.push(id);
            }
        }
        // Phần sót của lượt tách hỏng trước đó, khi nhánh này chưa thành khách.
        for left in crate::tenancy::relocate::left_of(control, tenant).await? {
            if left.placement != current && !ids.contains(&left.placement) {
                ids.push(left.placement);
            }
        }
        let setup = self.setup()?;
        let (modules, control_plane) = setup.tenant_tables()?;
        let mut copies = Vec::with_capacity(ids.len());
        for id in ids {
            let name = self.placement_name(id).await?;
            let unreachable = |error: String| tenant_erase_copy_unreachable(&name, &error);
            let database = self
                .registry()
                .placement_database(PlacementId::from_uuid(id))
                .await
                .map_err(|error| unreachable(error.message()))?;
            if same_database(live, &database)
                .await
                .map_err(|error| unreachable(error.to_string()))?
            {
                continue;
            }
            // Đọc bảng ngay (chạy truy vấn thật trên database đó) và mở nơi lưu file: không với tới thì dừng ở đây.
            let tables = TenantTables::read(&database, &database, &modules, &control_plane)
                .await
                .map_err(|error| unreachable(error.to_string()))?;
            let store = self
                .registry()
                .placement_storage(PlacementId::from_uuid(id))
                .await
                .map_err(|error| unreachable(error.message()))?;
            copies.push(CopyAt { id, name, database, tables, store });
        }
        Ok(copies)
    }

    async fn placement_name(&self, id: Uuid) -> Result<String, Error> {
        let select = Query::select()
            .column(Alias::new("name"))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let row = self.registry().control().write().query_one(&select).await?;
        Ok(match row {
            Some(row) => row.try_get::<String>("", "name")?,
            None => id.to_string(),
        })
    }

    /// Deletes every row of `tenant` at `copy` (retained tables too: the tenant's own placement keeps the rows the
    /// law requires) and the files under `tenants/<id>/` in the placement's own file storage.
    pub(super) async fn erase_copy(
        &self,
        copy: &CopyAt,
        tenant: TenantId,
        held: &Erasing<'_>,
    ) -> Result<TenantErasedCopy, Error> {
        let unreachable = |error: String| tenant_erase_copy_unreachable(&copy.name, &error);
        let at_control = self.at_control(&copy.database).await?;
        let transaction = copy.database.begin_write().await?;
        let rows = copy
            .tables
            .delete(&transaction, tenant, |_| true)
            .await
            .map_err(|error| unreachable(error.to_string()))?
            .iter()
            .map(|table| table.rows)
            .sum::<u64>();
        held.commit(transaction, at_control).await?;
        let mut files = 0;
        if let Some(store) = &copy.store {
            files = delete_files(
                &**store,
                &format!("tenants/{}/", tenant.as_uuid()),
                &Default::default(),
                Some(held),
            )
            .await
            .map_err(|error| match error.kind() {
                // Lời từ chối của `held`, không phải lỗi của nơi lưu.
                ErrorKind::Conflict => error,
                _ => unreachable(error.message()),
            })?;
        }
        // Bản sao đã mất: lượt dời cũ thôi đánh dấu nơi đó — xoá hẳn hỏng ở bước sau thì gọi lại không đòi nơi đó nữa.
        crate::tenancy::moves::copy_gone(
            self.registry().control().write(),
            tenant.as_uuid(),
            copy.id,
        )
        .await?;
        tracing::warn!(tenant_id = %tenant, placement = %copy.name, rows, files, "copy of an erased tenant's data deleted");
        Ok(TenantErasedCopy { placement: copy.name.clone(), rows, files })
    }
}
