//! Starting a split / merge: the checks and the plan, then one transaction on the control database that locks the tenants
//! of the run, checks again what another party may have changed since, and saves the run.

use crate::time::Timestamp;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use uuid::Uuid;

use super::prepare::{Prepared, Spec, Stage};
use super::run::{RelocationInput, TenantRelocations};
use super::store::{self, Column, Entity, Options};
use super::{RelocationKind, TenantRelocation, errors};
use crate::db::{GlobalTx, Queries as _};
use crate::error::Error;
use crate::event::Actor;
use crate::i18n::Language;
use crate::tenancy::admin::{
    MAX_TENANT_DEPTH, TenantRow, hold_placement, lock_tree, path_depth, path_of,
};
use crate::tenancy::erasure::{Waiting, unfinished_run};
use crate::tenancy::{TenantId, TenantStatus, errors as tenancy};

/// A run about to be saved.
struct NewRun<'a> {
    id: Uuid,
    spec: &'a Spec,
    prepared: &'a Prepared,
    /// Carries out this request of a tenant.
    request: Option<Uuid>,
    model: store::entity::ActiveModel,
    /// Nothing conflicts: the run may go on (otherwise it is only kept as `failed`, with its report).
    planned: bool,
    enqueue: bool,
    at: Timestamp,
}

impl TenantRelocations {
    /// Starts run `input` (or carries out the tenant's request `request` with the values of `input`):
    /// checks, plans; the first blocking reason becomes an error; if there are conflicts, saves the run as
    /// `failed` with a report and returns `tenancy.relocation_conflict`. A tenant takes part in one run at a time: of
    /// several starts at once, one is saved and the others get `tenancy.relocation_in_progress`. The id and slug of the
    /// new tenant of a split are taken at once (a `provisioning` tenant). Nothing is copied yet: call
    /// [`run`](Self::run) (CLI); with `enqueue`, the job `kernel.relocate` runs it (REST).
    pub async fn start(
        &self,
        actor: Actor,
        input: &RelocationInput,
        request: Option<Uuid>,
        enqueue: bool,
    ) -> Result<TenantRelocation, Error> {
        let spec = input.spec();
        spec.check(true)?;
        // Yêu cầu trước, khách sau: lượt của chính yêu cầu này đã đổi trạng thái khách, và lý do chặn sẽ che mất điều đó.
        if let Some(id) = request {
            let row = self.find(id).await?;
            if row.finished_at.is_some() {
                return Err(errors::request_closed(&id.to_string(), &row.state));
            }
            if row.state != store::REQUESTED {
                return Err(errors::in_progress(&id.to_string()));
            }
        }
        let mut prepared = self.prepare(&spec, Stage::New).await?;
        if !prepared.blockers.is_empty() {
            return Err(prepared.blockers.swap_remove(0));
        }
        let (plan, mut refusals) = self.plan_of(&prepared, Language::En).await?;
        if !refusals.is_empty() {
            return Err(refusals.swap_remove(0));
        }
        let at = Timestamp::now();
        let id = request.unwrap_or_else(store::new_id);
        let planned = plan.conflicts.is_empty();
        let state = if planned { store::PLANNED } else { store::FAILED };
        let model = store::entity::ActiveModel {
            id: Set(id),
            kind: Set(spec.kind.as_str().to_owned()),
            state: Set(state.to_owned()),
            source_tenant_id: Set(prepared.source.id),
            target_tenant_id: Set(Some(prepared.target_id)),
            org_id: Set(Some(prepared.org.as_uuid())),
            placement_id: Set(Some(prepared.placement.id)),
            options: Set(spec.options.json()?),
            plan: Set(Some(serde_json::to_string(&plan).map_err(Error::internal)?)),
            tables: Set("[]".to_owned()),
            error: Set(None),
            runner: Set(None),
            runner_until: Set(None),
            requested_by: sea_orm::ActiveValue::NotSet,
            created_by: Set(actor.user_id),
            created_at: Set(at),
            updated_at: Set(at),
            finished_at: Set((!planned).then_some(at)),
        };
        let new =
            NewRun { id, spec: &spec, prepared: &prepared, request, model, planned, enqueue, at };
        // Hai lượt khoá chung khách theo cùng thứ tự nên không khoá chết nhau; vẫn chạy lại được khi database báo bận.
        let saved = &new;
        self.control().write_with_retry(move || async move { self.save(saved).await }).await?;
        if !planned {
            return Err(errors::conflict(plan.conflicts.len(), &id.to_string()));
        }
        tracing::info!(relocation_id = %id, kind = spec.kind.as_str(), source = %prepared.source.slug, "tenant relocation planned");
        self.get(id).await
    }

    /// Saves the run, in one transaction with the locks and checks that make it the only one of its tenants.
    async fn save(&self, new: &NewRun<'_>) -> Result<(), Error> {
        let control = self.begin_control().await?;
        let transaction = &control.transaction;
        if new.planned {
            claim(&control, new).await?;
        }
        match new.request {
            Some(request) => {
                // Điều kiện trạng thái trong chính câu ghi: hai người cùng thực hiện một yêu cầu thì chỉ một người qua.
                let taken = Entity::update_many()
                    .set(new.model.clone())
                    .filter(Column::Id.eq(request))
                    .filter(Column::State.eq(store::REQUESTED))
                    .exec(transaction)
                    .await?;
                if taken.rows_affected != 1 {
                    return Err(errors::in_progress(&request.to_string()));
                }
            }
            None => {
                let mut model = new.model.clone();
                model.requested_by = Set(None);
                model.insert(transaction).await?;
            }
        }
        if new.planned {
            self.enqueue_run(transaction, new.id, new.at, new.enqueue).await?;
        }
        control.commit().await?;
        // Khách mới của lượt tách lấy ID mà một khách dở dang của bản cũ có thể vừa trả.
        self.registry.invalidate(TenantId::from_uuid(new.prepared.target_id));
        Ok(())
    }

    /// The new tenant on a split (`provisioning`), if not yet present: a run planned by an earlier version did not
    /// take the id and slug when it started.
    pub(super) async fn create_target(
        &self,
        prepared: &Prepared,
        options: &Options,
        lease: &super::lease::Lease,
    ) -> Result<(), Error> {
        let plane = crate::tenancy::admin::plane(self.control());
        let target = plane.read_latest();
        if target.find::<TenantRow>().filter(TenantRow::ID.eq(prepared.target_id)).exists().await? {
            return Ok(());
        }
        let control = plane.begin_write().await?;
        hold_placement(&control, prepared.placement.id).await?;
        if options.keep_parent {
            lock_tree(&control).await?;
        }
        insert_target(&control, prepared, options).await?;
        lease.hold_in(&control.transaction).await?;
        control.commit().await
    }
}

/// Locks the tenants of the run and checks what [`TenantRelocations::prepare`] saw before the locks; on a split, takes
/// the id and slug of the new tenant.
async fn claim(control: &GlobalTx, new: &NewRun<'_>) -> Result<(), Error> {
    let prepared = new.prepared;
    let split = new.spec.kind == RelocationKind::Split;
    // Placement, cây, khách, rồi dòng của lượt: cùng thứ tự với mọi nơi khoá nhiều thứ trong số đó.
    if split {
        hold_placement(control, prepared.placement.id).await?;
    }
    lock_tree(control).await?;
    let ids = [prepared.source.id, prepared.target_id];
    let rows = lock_tenants(control, &ids).await?;
    // Xem lại dưới khoá: ai đó có thể vừa chạy xong chính yêu cầu này, và khách mới của họ không phải là lý do để nêu.
    if let Some(request) = new.request {
        let row = Entity::find_by_id(request).one(&control.transaction).await?;
        if row.is_none_or(|row| row.state != store::REQUESTED) {
            return Err(errors::in_progress(&request.to_string()));
        }
    }
    let ids = if split { &ids[..1] } else { &ids[..] };
    for &id in ids {
        // Lượt khác giành khách trước nói lên nhiều hơn trạng thái nó đã đặt: kiểm trước.
        if let Some(run) = unfinished_run(&control.transaction, id, Waiting::Counts).await? {
            return Err(errors::in_progress(&run.id().to_string()));
        }
        match rows.iter().find(|row| row.id == id) {
            Some(row) if row.status == TenantStatus::Active.as_str() => {}
            Some(row) => return Err(errors::not_active(&row.slug, &row.status)),
            None => return Err(tenancy::tenant_not_found(&id.to_string())),
        }
    }
    if split {
        super::leftovers::take_from_deleters(&control.transaction, prepared.target_id).await?;
        if let Some(row) = rows.iter().find(|row| row.id == prepared.target_id) {
            super::leftovers::take_back(control, row).await?;
        }
        insert_target(control, prepared, &new.spec.options).await?;
    }
    Ok(())
}

/// Locks the rows of tenants `ids` until the end of `control`, in the order of their ids whatever the order of `ids`:
/// two parties that lock the same tenants never wait for each other in a circle. Returns the rows as they are now.
pub(super) async fn lock_tenants<A: crate::db::Access>(
    control: &crate::db::Tx<A>,
    ids: &[Uuid],
) -> Result<Vec<TenantRow>, Error> {
    control
        .find::<TenantRow>()
        .for_update()
        .filter(TenantRow::ID.is_in(ids.iter().copied()))
        .order_asc(TenantRow::ID)
        .all()
        .await
}

/// Writes the new tenant of a split, `provisioning`: nobody else can take its id or slug, and nobody can sign in to it
/// before the switch step. The caller holds the tenant tree when the new tenant is a child of the source tenant.
async fn insert_target(
    control: &GlobalTx,
    prepared: &Prepared,
    options: &Options,
) -> Result<(), Error> {
    let taken = control.find::<TenantRow>().filter(TenantRow::ID.eq(prepared.target_id));
    if taken.exists().await? {
        return Err(errors::tenant_exists(&prepared.target_id.to_string()));
    }
    let parent_path = if options.keep_parent {
        // Khách mới giữ cha là khách nguồn: không có đường dẫn của nguồn thì dừng, không ghi dòng lệch cây.
        let path = path_of(control, prepared.source.id).await?.ok_or_else(|| {
            Error::internal(format!("relocation: tenant {} has no path", prepared.source.id))
        })?;
        // Bước chuẩn bị đã kiểm, nhưng trước khoá: kiểm lại trần độ sâu dưới khoá cây.
        if path_depth(&path) >= MAX_TENANT_DEPTH {
            return Err(tenancy::tenant_too_deep(MAX_TENANT_DEPTH));
        }
        Some(path)
    } else {
        None
    };
    let at = Timestamp::now();
    let slug = options.slug.clone().unwrap_or_default();
    let row = TenantRow {
        path: crate::tenancy::admin::tenant_path(parent_path.as_deref(), prepared.target_id),
        id: prepared.target_id,
        slug: slug.clone(),
        name: options.name.clone().unwrap_or_default(),
        status: TenantStatus::Provisioning.as_str().to_owned(),
        parent_id: options.keep_parent.then_some(prepared.source.id),
        placement_id: prepared.placement.id,
        created_at: at,
        updated_at: at,
        read_only: false,
    };
    // Trùng ID đã kiểm ở trên; còn lại là trùng slug với khách vừa được tạo.
    control.insert(row).exec().await.map(|_| ()).map_err(|error| {
        if crate::db::is_unique_violation(&error) {
            tenancy::tenant_slug_taken(&slug)
        } else {
            error
        }
    })
}
