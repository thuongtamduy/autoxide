//! The steps of one split / merge run. Each step is re-runnable; there is no transaction across the two
//! databases: copying is ONE transaction at the target, switching is one transaction at the control database,
//! and cleaning is one transaction at the source and deletes the rows that went (they already exist at the target);
//! on a merge it deletes every row of the merged tenant except tables retained by law, its keys and its queues (the
//! rows a `merge_remap` left out included).

use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, Value};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Serialize;
use uuid::Uuid;

use super::policy::{Resolved, Treatment};
use super::prepare::{Prepared, Spec, Stage};
use super::run::TenantRelocations;
use super::store::{self, Column, Model, Options};
use super::{RelocationContext, RelocationKind, errors};
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::{Actor, Event};
use crate::secret::{Sealer, is_sealed};
use crate::sync::relocation as sync;
use crate::tenancy::admin::{MAX_TENANT_DEPTH, TenantRow, plane};
use crate::tenancy::{PlacementId, TenantContext, TenantId, TenantStatus, TenantTableRows};
use crate::transfer::{CopiedTable, Row, TenantTables, TransferError, primary_key, tenant_is};

mod blobs;
mod clean;
mod freeze;
mod rows;
mod unborn;

pub(super) use freeze::is_draining;
pub(super) use unborn::is_left_over;

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// A split or merge of tenants (payload of the `kernel.relocation_*` events).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub(crate) struct RelocationEvent {
    relocation_id: Uuid,
    kind: RelocationKind,
    source_tenant_id: Uuid,
    target_tenant_id: Option<Uuid>,
    org_id: Option<Uuid>,
    /// Root tenant of the tree that holds the data before and after (moving the combined reporting store).
    from_root: Option<Uuid>,
    to_root: Option<Uuid>,
}

impl RelocationEvent {
    fn of(row: &Model, kind: RelocationKind, options: &Options) -> Self {
        RelocationEvent {
            relocation_id: row.id,
            kind,
            source_tenant_id: row.source_tenant_id,
            target_tenant_id: row.target_tenant_id,
            org_id: row.org_id,
            from_root: options.from_root,
            to_root: options.to_root,
        }
    }
}

/// Payload of `kernel.relocation_started`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(transparent)]
pub(in crate::tenancy) struct Started(RelocationEvent);

impl Event for Started {
    const NAME: &'static str = "kernel.relocation_started";
}

/// Payload of `kernel.relocation_finished`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(transparent)]
pub(in crate::tenancy) struct Finished(RelocationEvent);

impl Event for Finished {
    const NAME: &'static str = "kernel.relocation_finished";
}

/// Payload of `kernel.relocation_failed`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(transparent)]
pub(in crate::tenancy) struct Failed(RelocationEvent);

impl Event for Failed {
    const NAME: &'static str = "kernel.relocation_failed";
}

impl TenantRelocations {
    // Transaction ghi của database điều khiển bọc bằng handle control-plane của lớp `db`: sổ khách qua record, bảng
    // riêng của lượt tách / gộp vẫn qua `transaction` bên trong.
    async fn begin_control(&self) -> Result<crate::db::GlobalTx, Error> {
        plane(self.control()).begin_write().await
    }

    /// Sets `status` for tenants `ids` when the tenant is in one of `from`, in the control transaction `control`.
    async fn set_status<A: crate::db::Access>(
        &self,
        control: &crate::db::Tx<A>,
        ids: &[Uuid],
        from: &[TenantStatus],
        status: TenantStatus,
    ) -> Result<u64, Error> {
        // Từng dòng, theo ID, như mọi chỗ khoá nhiều khách: hai lượt không khoá chéo nhau.
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        let mut updated = 0;
        for id in ids {
            let from = from.iter().map(|status| status.as_str().to_owned());
            updated += control
                .update::<TenantRow>()
                .set(TenantRow::STATUS, status.as_str().to_owned())
                .set(TenantRow::UPDATED_AT, Timestamp::now())
                .filter(TenantRow::ID.eq(id))
                .filter(TenantRow::STATUS.is_in(from))
                .exec()
                .await?;
            self.registry.invalidate(TenantId::from_uuid(id));
        }
        Ok(updated)
    }

    /// Tenants locked during the run: the source tenant, and the receiving tenant on a merge.
    fn frozen_tenants(row: &Model, kind: RelocationKind) -> Vec<Uuid> {
        let mut ids = vec![row.source_tenant_id];
        if kind == RelocationKind::Merge {
            ids.extend(row.target_tenant_id);
        }
        ids
    }

    /// Saves `options` of run `row`, while `runner` holds it.
    pub(super) async fn save_options(
        &self,
        row: &Model,
        runner: &str,
        options: &Options,
    ) -> Result<(), Error> {
        Entity::update_options(self.control().write(), row, runner, options).await
    }

    /// Records the event `event` for tenant `tenant` in its own database (outside other transactions).
    async fn record<E: Event>(
        &self,
        tenant: Uuid,
        actor: Actor,
        relocation: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let context = self.registry.tenant(TenantId::from_uuid(tenant)).await?;
        let subject = Some(format!("kernel.relocation:{relocation}"));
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

    /// Re-checks, tables and context of a saved run.
    async fn reopen(
        &self,
        row: &Model,
    ) -> Result<(Prepared, TenantTables, Vec<Resolved>, RelocationContext), Error> {
        let spec = Self::spec_of(row)?;
        let prepared = self.prepare(&spec, Stage::Frozen(row)).await?;
        let (source, target) = databases(&prepared)?;
        // Bảng một dòng mỗi khách: khách nhận đã có dòng chưa thì theo điều ghi ở cuối bước đóng băng, không nhìn lại —
        // chính bước chép ghi dòng vào đó. Lượt đóng băng bởi bản cũ chưa ghi: như mọi bảng khác.
        let occupied = Options::parse(&row.options)?.occupied.unwrap_or_default();
        let (tables, resolution, mut context) =
            self.resolve(row.id, &prepared, (&source, &target), true, Some(&occupied)).await?;
        let mut resolved = resolution.resolved;
        // Lượt gộp: dòng module ánh xạ sang dòng sẵn có của khách nhận không chép, không kiểm — theo bản đồ lưu ở cuối
        // bước đóng băng (chép và kiểm cùng một bản đồ). Chỉ khi hai khách còn đóng băng (chép, kiểm): sau bước chuyển
        // bước dọn của lượt gộp xoá hết dòng của khách bị gộp, không cần bản đồ.
        if [store::FROZEN, store::COPIED].contains(&row.state.as_str()) {
            let stored = Options::parse(&row.options)?.remaps.unwrap_or_default();
            let retained = self.setup.retained()?;
            self.setup
                .policies()?
                .apply_remaps(&tables, &mut resolved, &mut context, Some(&stored), &retained)
                .await?;
        }
        Ok((prepared, tables, resolved, context))
    }

    /// `frozen` → `copied`: (split) creates the new tenant as `provisioning`; copies in ONE transaction at
    /// the target every table according to policy, keeping primary keys and changing `tenant_id`; then the
    /// `Custom` tables, each in batches of its own transactions (re-runnable).
    pub(super) async fn copy(&self, row: &Model, runner: &str) -> Result<(), Error> {
        let (mut prepared, tables, mut resolved, mut context) = self.reopen(row).await?;
        let options = Options::parse(&row.options)?;
        // Dòng đích không nhận được (khoá chính / giá trị unique khách khác giữ ở database đích — bản sao giữ lại khi
        // tách, hay khách thứ ba ghi sau kế hoạch): kiểm trước khi ghi gì (chỉ đọc, như kế hoạch). Chép thì không bao
        // giờ qua: lượt `failed`, các khách phục vụ lại, không để chúng đóng băng chờ người gỡ dòng của khách khác.
        // Phần đó đã commit (lần chạy trước): đích giữ chính những dòng này, có thể đã được module sửa.
        let committed = super::combine::committed(&context, row.id).await?;
        if committed.is_none()
            && let Some(blocker) = prepared.take_lasting_blocker()
        {
            return self.fail(row, runner, prepared.kind, blocker).await;
        }
        if !prepared.blockers.is_empty() {
            return Err(prepared.blockers.swap_remove(0));
        }
        if committed.is_none() {
            // Thứ module bỏ lại hay thu hẹp (`narrow.rs`): hai khách đang đóng băng nên câu trả lời như ở cuối bước đóng
            // băng. Hỏi TRƯỚC khi chép: "khách nhận cũng có" sai ngay khi dòng của khách bị gộp đã sang.
            // Lỗi thì dừng lượt, như lỗi của hook gộp dòng: chưa chép gì, không giữ hai khách đóng băng chờ sửa module.
            let retained = self.setup.retained()?;
            let policies = self.setup.policies()?;
            if let Err(error) =
                policies.apply_narrowing(&tables, &mut resolved, &mut context, &retained).await
            {
                // Một bên khác vừa chép xong lượt này: không được ghi `failed` lên dữ liệu đã sang, chạy lại bước.
                if super::combine::committed(&context, row.id).await?.is_some() {
                    return Err(error);
                }
                return self.fail(row, runner, prepared.kind, error).await;
            }
        }
        for table in resolved.iter().filter(|_| committed.is_none()) {
            let Treatment::Select { condition, .. } = &table.treatment else { continue };
            let refused = super::plan::refused_rows(&tables, table, condition, &context).await?;
            if refused > 0 {
                let error = errors::rows_refused(&table.table, refused);
                return self.fail(row, runner, prepared.kind, error).await;
            }
        }
        if prepared.kind == RelocationKind::Split {
            // Slug bị lấy, hay cây khách sâu thêm, sau lần kiểm ở trên: khách mới chưa có, chưa chép gì.
            match self.create_target(&prepared, &options).await {
                Err(error) if ["tenant_slug_taken", "tenant_too_deep"].contains(&error.code()) => {
                    return self.fail(row, runner, prepared.kind, error).await;
                }
                created => created?,
            }
        }
        // File trước dòng: chép file hỏng thì đích chưa có gì đổi; chạy lại chép lại.
        let files = self
            .copy_blobs(
                &context,
                prepared.source.placement_id,
                prepared_target_placement(&prepared),
            )
            .await?;
        let sealer = self.key.sealer().await?;
        let target_tenant = context.target_tenant();
        // Bảng `Custom` kiểm trước (chỉ đọc): lỗi chắc chắn của bước chép (dữ liệu bị sửa…) dừng lượt khi đích chưa có gì
        // đổi — sau khi phần của kernel commit, khách nhận của lượt gộp đã mang dữ liệu nửa chừng.
        for table in &resolved {
            if let Treatment::Custom(handler) = &table.treatment {
                handler.check(&context).await?;
            }
        }
        let mut copied = match committed {
            // Phần của kernel đã commit (`combine.rs`): không chép lại.
            Some(copied) => copied,
            None => {
                match self.copy_rows((row, runner), &tables, &resolved, &context, &sealer).await? {
                    Ok(copied) => copied,
                    Err(refusal) => {
                        return self.fail(row, runner, prepared.kind, refusal).await;
                    }
                }
            }
        };
        // Bảng `Custom`: sau khi phần của kernel đã commit, mỗi bảng tự chép theo lô, mỗi lô một transaction ngắn (bảng
        // của một khách có thể tới hàng triệu dòng: một transaction cho cả bảng giữ khoá và bộ nhớ quá lâu). Lỗi giữa
        // chừng thì lượt dừng ở `frozen`, chạy lại từ đầu bước này; bảng bỏ qua dòng đã chép.
        for table in &resolved {
            if let Treatment::Custom(handler) = &table.treatment {
                let rows = handler.copy_into(&context).await?;
                copied.push(CopiedTable::new(table.table.clone(), rows));
            }
        }
        if prepared.kind == RelocationKind::Split {
            let tenant = TenantContext::new(
                target_tenant,
                options.slug.clone().unwrap_or_default(),
                options.name.clone().unwrap_or_default(),
                TenantStatus::Provisioning,
                PlacementId::from_uuid(prepared.placement.id),
                context.target().clone(),
            );
            self.seeds
                .seed_tenant(&self.registry, &tenant, |module, error| {
                    Error::internal(format!(
                        "module `{module}` cannot prepare the new tenant: {error}"
                    ))
                })
                .await?;
        }
        let rows: Vec<TenantTableRows> = copied.into_iter().map(TenantTableRows::from).collect();
        let json = serde_json::to_string(&rows).map_err(Error::internal)?;
        tracing::info!(relocation_id = %row.id, rows = rows.iter().map(|table| table.rows).sum::<u64>(), files, "tenant rows copied");
        self.set_state(self.control().write(), row, runner, store::COPIED, |query| {
            Ok(query.col_expr(Column::Tables, Expr::value(json)))
        })
        .await
    }

    /// The new tenant on a split (`provisioning`), if not yet present.
    async fn create_target(&self, prepared: &Prepared, options: &Options) -> Result<(), Error> {
        let plane = plane(self.control());
        let exists = plane
            .read_latest()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(prepared.target_id))
            .exists()
            .await?;
        if exists {
            return Ok(());
        }
        let at = Timestamp::now();
        let tx = plane.begin_write().await?;
        let parent_path = match options.keep_parent {
            false => None,
            true => {
                crate::tenancy::admin::lock_tree(&tx).await?;
                let path = crate::tenancy::admin::path_of(&tx, prepared.source.id).await?;
                // Khách mới giữ cha là khách nguồn: không có đường dẫn của nguồn thì dừng, không ghi dòng lệch cây.
                let path = path.ok_or_else(|| {
                    Error::internal(format!(
                        "relocation: tenant {} has no path",
                        prepared.source.id
                    ))
                })?;
                // Bước chuẩn bị đã kiểm, nhưng trước khoá: kiểm lại trần độ sâu dưới khoá cây.
                if crate::tenancy::admin::path_depth(&path) >= MAX_TENANT_DEPTH {
                    return Err(crate::tenancy::errors::tenant_too_deep(MAX_TENANT_DEPTH));
                }
                Some(path)
            }
        };
        tx.insert(TenantRow {
            path: crate::tenancy::admin::tenant_path(parent_path.as_deref(), prepared.target_id),
            id: prepared.target_id,
            slug: options.slug.clone().unwrap_or_default(),
            name: options.name.clone().unwrap_or_default(),
            status: TenantStatus::Provisioning.as_str().to_owned(),
            parent_id: options.keep_parent.then_some(prepared.source.id),
            placement_id: prepared.placement.id,
            created_at: at,
            updated_at: at,
            read_only: false,
        })
        .exec()
        .await
        .map_err(|error| {
            // ID đã kiểm ở trên, và chỉ lượt này tạo khách mang nó.
            if crate::db::is_unique_violation(&error) {
                crate::tenancy::errors::tenant_slug_taken(
                    options.slug.as_deref().unwrap_or_default(),
                )
            } else {
                error
            }
        })?;
        tx.commit().await?;
        Ok(())
    }

    /// `copied` → `verified`: every row that goes / is copied (by primary key) already exists at the target.
    pub(super) async fn verify(&self, row: &Model, runner: &str) -> Result<(), Error> {
        let (prepared, tables, resolved, context) = self.reopen(row).await?;
        // Lượt gộp: mọi bảng đã được so trong transaction chép, và dấu của transaction đó nói nó đã commit. Khoá ở nguồn
        // không còn nói đúng thứ phải có ở đích: module bỏ lại dòng (`narrow.rs`), gộp dòng và có thể sửa, xoá dòng con
        // vừa sang.
        let committed = super::combine::committed(&context, row.id).await?;
        for table in resolved.iter().filter(|_| committed.is_none()) {
            let Treatment::Select { condition, .. } = &table.treatment else { continue };
            let (wanted, present) =
                arrived(&tables, &context, table, condition, context.target().write()).await?;
            if present != wanted {
                // Nguồn đổi sau khi chép (không được xảy ra khi khách `moving`): chép lại.
                let _ =
                    self.set_state(self.control().write(), row, runner, store::FROZEN, Ok).await;
                return Err(errors::count_mismatch(&table.table, wanted, present));
            }
        }
        // Việc hẹn giờ của lượt tách: job nào đi thì phải có ở khách mới trước khi bước dọn xoá nó ở nguồn.
        if committed.is_none() {
            let policies = self.setup.policies()?;
            for waiting in policies.waiting_jobs(&tables, &resolved, &context, false).await? {
                let (wanted, present) = (
                    waiting.going.len() as u64,
                    super::jobs::arrived(&tables, &waiting, &context).await?.len() as u64,
                );
                if present != wanted {
                    let _ = self
                        .set_state(self.control().write(), row, runner, store::FROZEN, Ok)
                        .await;
                    return Err(errors::count_mismatch(&waiting.queue, wanted, present));
                }
            }
        }
        // Nội dung của mọi file đi theo phải có ở đích trước khi bước dọn xoá dòng ở nguồn: thiếu (một việc dọn nơi lưu vừa
        // xoá, đích hỏng giữa chừng) thì chép lại, không để dòng ở đích trỏ tới nội dung không còn ở đâu.
        let missing = self.blobs_missing(&context, &prepared).await?;
        if missing > 0 {
            let _ = self.set_state(self.control().write(), row, runner, store::FROZEN, Ok).await;
            return Err(errors::files_missing(missing));
        }
        self.set_state(self.control().write(), row, runner, store::VERIFIED, Ok).await
    }

    /// The root tenant of the tree that contains tenant `tenant`.
    async fn root(&self, tenant: Uuid) -> Result<Uuid, Error> {
        let above = self.registry.tenant_ancestors(TenantId::from_uuid(tenant)).await?;
        Ok(above.last().map_or(tenant, TenantId::as_uuid))
    }

    /// `verified` → `switched`: one transaction at the control database: the new tenant becomes active / the
    /// merged tenant becomes `merged`, domains bound to a node in the branch and child tenants follow; on a merge the
    /// receiving tenant reopens (on a split the source tenant reopens in `clean`).
    pub(super) async fn switch(&self, row: &Model, runner: &str) -> Result<(), Error> {
        let (prepared, _, _, context) = self.reopen(row).await?;
        let mut options = Options::parse(&row.options)?;
        let (source, target) = (prepared.source.id, prepared.target_id);
        // Nút của nhánh (khi tách) đọc TRƯỚC khi mở transaction ghi của database điều khiển: đích có thể chính là
        // database đó (placement `main`), và trên SQLite pool ghi chỉ có một kết nối — đọc qua nó trong lúc
        // transaction đang giữ thì chờ mãi (`ConnectionAcquire(Timeout)`).
        let branch = match prepared.kind {
            RelocationKind::Split => Some(
                super::plan::branch(context.target(), context.target_tenant(), prepared.org)
                    .await?,
            ),
            RelocationKind::Merge => None,
        };
        // Hook của module nhận handle mọi khách của lớp `db` bọc đúng transaction này; phần còn lại của bước
        // dùng transaction bên trong, commit một lần ở cuối.
        let control = crate::db::Tx {
            transaction: self.control().begin_write().await?,
            access: crate::db::EveryTenant,
        };
        let transaction = &control.transaction;
        // Việc đồng bộ của module (vd chép rào quyền) TRƯỚC khi khách mới hoạt động, trong cùng
        // transaction: lỗi thì không gì đổi, khách mới không mở.
        let switch = super::RelocationSwitch {
            kind: prepared.kind,
            source: TenantId::from_uuid(source),
            target: TenantId::from_uuid(target),
        };
        for hook in self.setup.policies()?.switch_hooks() {
            hook.switch(&control, &switch).await?;
        }
        let domains: Vec<String>;
        match prepared.kind {
            RelocationKind::Split => {
                let from_root = self.root(source).await?;
                options.from_root = Some(from_root);
                options.to_root = Some(if options.keep_parent { from_root } else { target });
                domains = self.move_domains(&control, source, target, branch.as_deref()).await?;
                self.set_status(
                    &control,
                    &[target],
                    &[TenantStatus::Provisioning],
                    TenantStatus::Active,
                )
                .await?;
                // Khách nguồn còn `moving` tới khi bước `clean` xoá phần đã đi và ghi mốc đồng bộ (`sync::relocation`):
                // mở sớm hơn thì một lần ghi chưa commit có ID nhỏ hơn mốc lọt qua mọi thiết bị vừa tải lại.
            }
            RelocationKind::Merge => {
                options.from_root = Some(self.root(source).await?);
                options.to_root = Some(self.root(target).await?);
                domains = self.move_domains(&control, source, target, None).await?;
                adopt_children(&control, source, target).await?;
                self.set_status(&control, &[source], &[TenantStatus::Moving], TenantStatus::Merged)
                    .await?;
                self.set_status(&control, &[target], &[TenantStatus::Moving], TenantStatus::Active)
                    .await?;
            }
        }
        options.switched_at = Some(Timestamp::now());
        let json = options.json()?;
        self.set_state(transaction, row, runner, store::SWITCHED, |query| {
            Ok(query.col_expr(Column::Options, Expr::value(json)))
        })
        .await?;
        control.commit().await?;
        for domain in &domains {
            self.registry.invalidate_domain(domain);
        }
        for id in [source, target] {
            self.registry.invalidate(TenantId::from_uuid(id));
        }
        tracing::info!(relocation_id = %row.id, "tenant relocation switched");
        Ok(())
    }
}

/// Placement of the receiving tenant (split: the chosen placement; merge: the receiving tenant's placement).
fn prepared_target_placement(prepared: &Prepared) -> Uuid {
    prepared.placement.id
}

/// Source and target databases of the run (checked: openable, fully migrated, different).
fn databases(
    prepared: &Prepared,
) -> Result<(crate::database::Database, crate::database::Database), Error> {
    if let Some(databases) = &prepared.databases {
        return Ok(databases.clone());
    }
    let reasons: Vec<String> = prepared
        .blockers
        .iter()
        .map(|error| format!("{}: {}", error.code(), error.message()))
        .collect();
    Err(Error::internal(format!(
        "the databases of the relocation cannot be used: {}",
        reasons.join("; ")
    )))
}

/// Overrides a row before writing it to the target: the new tenant, the parent node of the root (tables that
/// mirror the organization tree), and secrets re-encrypted for the new tenant.
fn rewrite(
    row: &mut Row,
    context: &RelocationContext,
    table: &Resolved,
    sealed: &[super::SealedColumn],
    sealer: &Sealer,
) -> Result<(), TransferError> {
    let failed = |error: Error| TransferError::new(format!("`{}`: {error}", table.table));
    row.set("tenant_id", Value::Uuid(Some(context.target_tenant().as_uuid())));
    // Lượt gộp: tham chiếu tới dòng được ánh xạ trỏ sang dòng tương ứng của khách nhận.
    for rewritten in context.remaps().columns(&table.table) {
        let column = rewritten.column.as_str();
        if let Some(to) = row.uuid(column).and_then(|from| rewritten.map.get(&from)) {
            row.set(column, Value::Uuid(Some(*to)));
        }
    }
    super::narrow::write_into(row, context.remaps().written(&table.table));
    // Dòng đặt trên nhánh được chép sang (danh mục dùng chung, lệnh chặn): đứng ở nút gốc của khách mới.
    if let Some(unit) = table.rehomed
        && let Some(root) = row.uuid(unit).and_then(|held| context.rehome(held))
    {
        row.set(unit, Value::Uuid(Some(root)));
    }
    if let Some((id, parent)) = table.org_tree {
        match context.kind() {
            RelocationKind::Split if row.uuid(id) == Some(context.org().as_uuid()) => {
                row.set(parent, Value::Uuid(None));
            }
            RelocationKind::Merge if row.uuid(id) == Some(context.source_tenant().as_uuid()) => {
                row.set(parent, Value::Uuid(Some(context.org().as_uuid())));
            }
            _ => {}
        }
    }
    for column in sealed {
        let Some(value) = row.text(column.column).map(str::to_owned) else { continue };
        // Chuỗi rỗng: "không có secret" (vd nhà cung cấp OIDC public client không có `client_secret`), như NULL.
        if value.is_empty() {
            continue;
        }
        if !is_sealed(&value) {
            // Cột khai secret mà dòng mang chữ trơn: dòng bị ghi thẳng / sửa. Không chép im lặng, không niêm phong hộ
            // ("rửa" giá trị lạ thành secret hợp lệ ở khách đích) — dừng, người vận hành xem dòng đó.
            if column.when.is_none_or(|flag| row.flag(flag)) {
                return Err(TransferError::new(format!(
                    "`{}`: column `{}` is declared sealed but a row holds plain text; fix that row (set the \
                     secret again) before relocating",
                    table.table, column.column
                )));
            }
            continue;
        }
        let key = match row.get(column.row_column) {
            Some(found) => crate::transfer::canonical(found).unwrap_or_default(),
            None => String::new(),
        };
        let plain =
            sealer.open(context.source_tenant(), column.purpose, &key, &value).map_err(failed)?;
        let again =
            sealer.seal(context.target_tenant(), column.purpose, &key, &plain).map_err(failed)?;
        row.set(column.column, Value::String(Some(again)));
    }
    Ok(())
}

struct Entity;

impl Entity {
    /// Writes `options` of run `id`.
    // Chỉ khi `row` còn ở trạng thái đó và do `runner` giữ: bên chạy cũ, treo quá hạn lease rồi mới xong việc, không được ghi đè điều bên đang chạy đã
    // lưu.
    async fn update_options<C: sea_orm::ConnectionTrait>(
        connection: &C,
        row: &store::Model,
        runner: &str,
        options: &Options,
    ) -> Result<(), Error> {
        let updated = store::Entity::update_many()
            .col_expr(Column::Options, Expr::value(options.json()?))
            .filter(Column::Id.eq(row.id))
            .filter(Column::State.eq(row.state.as_str()))
            .filter(Column::Runner.eq(runner))
            .exec(connection)
            .await?;
        if updated.rows_affected == 1 {
            Ok(())
        } else {
            Err(errors::in_progress(&row.id.to_string()))
        }
    }
}

// Gộp khách: con của `source` thành con của `target`, và cả nhánh dưới chúng đổi đường dẫn (phần đầu là đường dẫn của
// `source` thành của `target`), trong transaction của bước chuyển. Nhánh của một khách nhỏ (khách con của một khách),
// nên đổi từng dòng; điều kiện chặn vòng (`target` nằm dưới `source`) đã kiểm ở bước chuẩn bị.
async fn adopt_children<A: crate::db::Access>(
    control: &crate::db::Tx<A>,
    source: Uuid,
    target: Uuid,
) -> Result<(), Error> {
    use crate::tenancy::admin::{below, lock_tree, path_of};
    // Khoá cây trước khi đọc đường dẫn nào: tạo khách hay gộp khác chạy cùng lúc chờ tới khi lần gộp này xong.
    lock_tree(control).await?;
    let missing = |id: Uuid| Error::internal(format!("relocation: tenant {id} has no path"));
    let from = path_of(control, source).await?.ok_or_else(|| missing(source))?;
    let to = path_of(control, target).await?.ok_or_else(|| missing(target))?;
    // Không xảy ra được: lúc đóng băng đã kiểm dưới khoá cây, và lượt gộp nào làm cây đổi tới mức này phải chờ lượt này (`freeze.rs`). Chốt cuối.
    if to.starts_with(from.as_str()) {
        return Err(Error::internal(format!(
            "relocation: tenant {target} is inside the branch of {source}"
        )));
    }
    // Trần độ sâu đã kiểm lúc lập và ngay trước khi đóng băng. Khách con tạo sau đó có thể làm nhánh sâu quá trần: dữ liệu đã sang, từ chối ở đây là giữ
    // hai khách đóng băng mãi. Vượt vài tầng không hỏng gì (cột và index còn chỗ), chỉ không tạo thêm được khách ở dưới đó. Khoá theo ID.
    let branch = control
        .find::<TenantRow>()
        .filter(below(&from))
        .order_asc(TenantRow::ID)
        .for_update()
        .all()
        .await?;
    for row in branch {
        let Some(rest) = row.path.strip_prefix(from.as_str()) else { continue };
        let mut update = control.update::<TenantRow>().set(TenantRow::PATH, format!("{to}{rest}"));
        if row.parent_id == Some(source) {
            update = update
                .set(TenantRow::PARENT_ID, Some(target))
                .set(TenantRow::UPDATED_AT, Timestamp::now());
        }
        update.filter(TenantRow::ID.eq(row.id)).exec().await?;
    }
    // Con của `source` mà đường dẫn không nằm dưới nó (dữ liệu cũ có vòng, hay khúc bị migration cắt ở 32 tầng): vẫn
    // sang cha `target`, không để con của một khách đã gộp; đường dẫn của nó giữ nguyên (lệch `parent_id`, chấp nhận
    // với dữ liệu hỏng sẵn). Không bao giờ để `target` tự làm cha mình.
    control
        .update::<TenantRow>()
        .set(TenantRow::PARENT_ID, Some(target))
        .set(TenantRow::UPDATED_AT, Timestamp::now())
        .filter(TenantRow::PARENT_ID.eq(Some(source)))
        .filter(TenantRow::ID.ne(target))
        .exec()
        .await?;
    Ok(())
}

/// Of the rows of `table` that go (by `condition`, read at the source), how many are at the target under the target
/// tenant, read through `target` (the copy step's transaction, or the target database): `(wanted, present)`, by
/// primary key without `tenant_id`.
async fn arrived<C: sea_orm::ConnectionTrait>(
    tables: &TenantTables,
    context: &RelocationContext,
    entry: &Resolved,
    condition: &Condition,
    target: &C,
) -> Result<(u64, u64), Error> {
    let table = entry.table.as_str();
    // Nguồn đọc qua kết nối "mới nhất": mở được trong lúc transaction ghi của cùng database đang mở (gộp cùng
    // database trên SQLite chỉ có một kết nối ghi).
    let source = context.source().fresh_connection();
    let pk: Vec<String> = primary_key(source, table)
        .await
        .map_err(transfer)?
        .into_iter()
        .filter(|column| column != "tenant_id")
        .collect();
    let mut wanted =
        tables.values(source, table, &pk, condition.clone()).await.map_err(transfer)?;
    if wanted.is_empty() {
        return Ok((0, 0));
    }
    // Cột viết lại (`merge_remap`, đơn vị của dòng đặt trên nhánh) nằm trong khoá chính: ở đích dòng mang khoá đã viết lại.
    for key in &mut wanted {
        entry.rewrite_key(context, &pk, key);
    }
    // Chỉ tra khoá đang đi (theo lô), không đọc mọi dòng của khách nhận: chạy trong transaction ghi của bước chép.
    let found =
        super::keys::held(tables, target, table, &pk, &wanted, tenant_is(context.target_tenant()))
            .await?;
    let present = wanted.iter().filter(|key| found.contains(*key)).count() as u64;
    Ok((wanted.len() as u64, present))
}
