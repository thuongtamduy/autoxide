//! Checks a split / merge run before it runs: the input, the state of the tenants, nodes, placements,
//! databases (every blocking reason, not stopping at the first) and then plans the tables.

use std::collections::BTreeSet;

use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::plan::{self, Report};
use super::records::{NamedRecords, Resolution, Travel};
use super::resolver::Asked;
use super::run::TenantRelocations;
use super::store::{self, Column, Entity, Model, Options};
use super::{RelocationContext, RelocationKind, errors};
use crate::database::Database;
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::tenancy::admin::{MAX_TENANT_DEPTH, PlacementRow, TenantRow, path_depth, plane};
use crate::tenancy::{
    DEFAULT_TENANT, MAIN_PLACEMENT, OrgId, PlacementId, TenantId, TenantStatus, errors as tenancy,
};
use crate::transfer::{TenantTables, TransferError, same_database};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// Normalized parameters of a run.
#[derive(Debug, Clone)]
pub(crate) struct Spec {
    pub(crate) kind: RelocationKind,
    /// The tenant whose data goes (ID or slug).
    pub(crate) tenant: String,
    pub(crate) org: Option<Uuid>,
    pub(crate) into: Option<String>,
    pub(crate) under_org: Option<Uuid>,
    pub(crate) options: Options,
}

impl Spec {
    /// Input errors (gathered once).
    pub(crate) fn check(&self, need_placement: bool) -> Result<(), Error> {
        let mut problems = Vec::new();
        if self.options.reason.trim().is_empty() {
            problems.push(FieldError::new(
                "reason",
                "required",
                "is required: say why the data moves between tenants (contract, consent)",
            ));
        }
        match self.kind {
            RelocationKind::Split => {
                if self.org.is_none() {
                    problems.push(FieldError::new("org_id", "required", "is required to split"));
                }
                match &self.options.slug {
                    Some(slug) if crate::tenancy::admin::is_slug(slug) => {}
                    _ => problems.push(FieldError::new(
                        "slug",
                        "invalid",
                        "is required to split: 1 to 63 lower-case letters, digits and `-`",
                    )),
                }
                if self.options.name.as_deref().is_none_or(|name| name.trim().is_empty()) {
                    problems.push(FieldError::new("name", "required", "is required to split"));
                }
                if need_placement && self.options.placement.is_none() {
                    problems.push(FieldError::new("placement", "required", "is required to split"));
                }
            }
            RelocationKind::Merge => {
                if self.into.is_none() {
                    problems.push(FieldError::new("into", "required", "is required to merge"));
                }
                if self.under_org.is_none() {
                    problems.push(FieldError::new("under_org", "required", "is required to merge"));
                }
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }
}

/// Where the run being checked stands.
#[derive(Clone, Copy)]
pub(super) enum Stage<'a> {
    /// Not saved yet.
    New,
    /// Saved, its tenants still served: everything it needs may have changed since.
    Planned(&'a Model),
    /// It holds its tenants: state it set itself is ignored.
    Frozen(&'a Model),
}

impl<'a> Stage<'a> {
    const fn run(self) -> Option<&'a Model> {
        match self {
            Stage::New => None,
            Stage::Planned(run) | Stage::Frozen(run) => Some(run),
        }
    }

    const fn frozen(self) -> bool {
        matches!(self, Stage::Frozen(_))
    }

    /// Whether the new tenant of a split may still have to be created.
    fn creates(self) -> bool {
        self.run().is_none_or(|run| [store::PLANNED, store::FROZEN].contains(&run.state.as_str()))
    }
}

impl Prepared {
    /// Why this run can never start: the first blocker that does not pass.
    pub(super) fn take_lasting_blocker(&mut self) -> Option<Error> {
        let lasting = |blocker: &Error| self.ended || !can_pass(blocker);
        let at = self.blockers.iter().position(lasting)?;
        Some(self.blockers.swap_remove(at))
    }
}

/// Whether what blocks a run can pass by itself or once an operator repairs a database: a tenant is suspended or being moved, a database does
/// not answer or misses migrations. Anything else (the branch is gone, the slug is taken) stays.
fn can_pass(blocker: &Error) -> bool {
    let codes = [
        "tenancy.relocation_not_active",
        "tenancy.relocation_in_progress",
        "tenancy.relocation_schema_differs",
        "tenant_placement_behind",
    ];
    blocker.kind() == crate::error::ErrorKind::Unavailable || codes.contains(&blocker.code())
}

/// Result of the check.
pub(crate) struct Prepared {
    pub(crate) kind: RelocationKind,
    pub(crate) source: TenantRow,
    pub(crate) target_id: Uuid,
    pub(crate) target_slug: String,
    pub(crate) org: OrgId,
    pub(crate) placement: PlacementRow,
    pub(crate) blockers: Vec<Error>,
    /// One of the tenants was erased, or merged into another.
    ended: bool,
    /// The source and target databases, when they can be opened and are fully migrated.
    pub(crate) databases: Option<(Database, Database)>,
}

fn has_ended(tenant: &TenantRow) -> bool {
    TenantStatus::parse(&tenant.status).is_some_and(TenantStatus::is_final)
}

impl TenantRelocations {
    // Sổ khách và placement đọc bản vừa commit (trước đây trên kết nối ghi): trạng thái quyết định lượt tách / gộp.
    pub(super) async fn tenant_row(&self, id_or_slug: &str) -> Result<TenantRow, Error> {
        let plane = plane(self.control());
        let latest = plane.read_latest();
        let found = latest.find::<TenantRow>();
        let found = match id_or_slug.parse::<Uuid>() {
            Ok(id) => found.filter(TenantRow::ID.eq(id)),
            Err(_) => found.filter(TenantRow::SLUG.eq(id_or_slug.to_owned())),
        };
        found.one().await?.ok_or_else(|| tenancy::tenant_not_found(id_or_slug))
    }

    pub(super) async fn placement_row(&self, id: Uuid) -> Result<PlacementRow, Error> {
        plane(self.control())
            .read_latest()
            .find::<PlacementRow>()
            .filter(PlacementRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| tenancy::tenant_placement_not_found(&id.to_string()))
    }

    pub(super) async fn database(&self, placement: &PlacementRow) -> Result<Database, Error> {
        self.registry
            .placement_database(PlacementId::from_uuid(placement.id))
            .await
            .map_err(|error| tenancy::tenant_move_unreachable(&placement.name, &error.message()))
    }

    /// A run that holds tenant `tenant` (source or target), or, for a run not saved yet, will: read through `connection`.
    //
    // Lượt đã lưu chỉ còn ở `planned` thì chưa giữ khách nào: ai đóng băng trước thì khách hết `active`, và bên kia chờ. Coi nó là chặn thì hai lượt
    // cùng lập (bản cũ không khoá lúc lập) chờ nhau mãi.
    pub(super) async fn holding_run<C: ConnectionTrait>(
        connection: &C,
        tenant: Uuid,
        stage: Stage<'_>,
    ) -> Result<Option<Uuid>, Error> {
        let mut runs = Entity::find()
            .filter(
                sea_orm::Condition::any()
                    .add(Column::SourceTenantId.eq(tenant))
                    .add(Column::TargetTenantId.eq(tenant)),
            )
            .filter(Column::State.is_in(store::UNFINISHED));
        if let Some(run) = stage.run() {
            runs = runs.filter(Column::Id.ne(run.id)).filter(Column::State.ne(store::PLANNED));
        }
        if let Some(run) = runs.one(connection).await? {
            return Ok(Some(run.id));
        }
        // Lượt dời khách giữa placement đang dở cũng chặn.
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
            .and_where(Expr::col(Alias::new("state")).is_in(["copying", "copied", "switched"]))
            .to_owned();
        Ok(match connection.query_one(&select).await? {
            Some(row) => Some(row.try_get::<Uuid>("", "id")?),
            None => None,
        })
    }

    /// Why the tenant `row` cannot take part in the run at `stage`: it is not served, or another run holds it.
    async fn tenant_blockers(
        &self,
        row: &TenantRow,
        stage: Stage<'_>,
    ) -> Result<Vec<Error>, Error> {
        let mut blockers = Vec::new();
        if row.id == DEFAULT_TENANT.as_uuid() {
            blockers.push(errors::platform());
        }
        if stage.frozen() {
            return Ok(blockers);
        }
        if row.status != TenantStatus::Active.as_str() {
            blockers.push(errors::not_active(&row.slug, &row.status));
        }
        if let Some(id) = Self::holding_run(self.control().write(), row.id, stage).await? {
            blockers.push(errors::in_progress(&id.to_string()));
        }
        Ok(blockers)
    }

    /// Checks run `spec`, which stands at `stage`.
    pub(super) async fn prepare(&self, spec: &Spec, stage: Stage<'_>) -> Result<Prepared, Error> {
        let source = self.tenant_row(&spec.tenant).await?;
        let mut blockers = self.tenant_blockers(&source, stage).await?;
        let mut ended = has_ended(&source);
        let source_placement = self.placement_row(source.placement_id).await?;
        let source_db = self.database(&source_placement).await;
        let (target_id, target_slug, org, target_placement) = match spec.kind {
            RelocationKind::Split => {
                let org = spec.org.unwrap_or_default();
                let name = spec.options.placement.clone().unwrap_or_default();
                let plane = plane(self.control());
                let found = plane
                    .read_latest()
                    .find::<PlacementRow>()
                    .filter(PlacementRow::NAME.eq(name.clone()))
                    .one()
                    .await?;
                let target_placement = match (found, stage.run()) {
                    (Some(found), _) => found,
                    (None, Some(row)) => {
                        self.placement_row(row.placement_id.unwrap_or_default()).await?
                    }
                    (None, None) => return Err(tenancy::tenant_placement_not_found(&name)),
                };
                let tenants = plane.read_latest();
                // Khách dở dang của một lượt tách trước đã hỏng thì lượt này dọn nó trước khi đóng băng (`steps/unborn.rs`).
                if !stage.frozen()
                    && let Some(found) =
                        tenants.find::<TenantRow>().filter(TenantRow::ID.eq(org)).one().await?
                    && !super::steps::is_left_over(self.control().write(), &found).await?
                {
                    blockers.push(errors::tenant_exists(&org.to_string()));
                }
                // Khách mới được tạo ở bước chép; tới lúc đó khách khác vẫn lấy được slug.
                if stage.creates() {
                    let slug = spec.options.slug.clone().unwrap_or_default();
                    let taken = tenants
                        .find::<TenantRow>()
                        .filter(TenantRow::SLUG.eq(slug.clone()))
                        .filter(TenantRow::ID.ne(org))
                        .exists()
                        .await?;
                    if taken {
                        blockers.push(tenancy::tenant_slug_taken(&slug));
                    }
                }
                if let Ok(database) = &source_db
                    && (org == source.id
                        || !crate::tenancy::OrgTree::is_within(
                            &crate::db::Raw::of(database.write()),
                            TenantId::from_uuid(source.id),
                            OrgId::from_uuid(org),
                            &[OrgId::from_uuid(source.id)],
                        )
                        .await?)
                {
                    blockers.push(errors::org_invalid(&org.to_string(), &source.slug));
                }
                // Khách mới giữ cha là khách nguồn: nằm ngay dưới nguồn, không được vượt trần độ sâu.
                if !stage.frozen()
                    && spec.options.keep_parent
                    && path_depth(&source.path) >= MAX_TENANT_DEPTH
                {
                    blockers.push(tenancy::tenant_too_deep(MAX_TENANT_DEPTH));
                }
                (org, spec.options.slug.clone().unwrap_or_default(), org, target_placement)
            }
            RelocationKind::Merge => {
                let target = self.tenant_row(spec.into.as_deref().unwrap_or_default()).await?;
                let under = spec.under_org.unwrap_or_default();
                blockers.extend(self.tenant_blockers(&target, stage).await?);
                ended |= has_ended(&target);
                let below =
                    self.registry.tenant_descendants(TenantId::from_uuid(source.id)).await?;
                // Vòng theo đường dẫn, hay theo `parent_id` (dữ liệu cũ có vòng: đích là con trực tiếp của nguồn mà
                // đường dẫn không nằm dưới nguồn).
                if target.id == source.id
                    || target.parent_id == Some(source.id)
                    || below.iter().any(|child| child.id.as_uuid() == target.id)
                {
                    blockers.push(errors::cycle(&target.slug));
                }
                // Con của nguồn thành con của đích: nhánh sâu nhất dưới nguồn (tính từ nguồn) đặt dưới đích.
                let branch = below.iter().map(|child| child.depth as usize).max().unwrap_or(0);
                if !stage.frozen() && path_depth(&target.path) + branch > MAX_TENANT_DEPTH {
                    blockers.push(tenancy::tenant_too_deep(MAX_TENANT_DEPTH));
                }
                let target_placement = self.placement_row(target.placement_id).await?;
                if let Ok(database) = self.database(&target_placement).await {
                    let within = crate::tenancy::OrgTree::is_within(
                        &crate::db::Raw::of(database.write()),
                        TenantId::from_uuid(target.id),
                        OrgId::from_uuid(under),
                        &[OrgId::from_uuid(target.id)],
                    )
                    .await?;
                    if !within {
                        blockers.push(errors::org_invalid(&under.to_string(), &target.slug));
                    }
                }
                (target.id, target.slug, under, target_placement)
            }
        };
        if target_placement.id != MAIN_PLACEMENT.as_uuid()
            && target_placement.schema_state != "ready"
        {
            blockers.push(tenancy::tenant_placement_behind(&target_placement.name));
        }
        let target_db = self.database(&target_placement).await;
        let databases = match (source_db, target_db) {
            (Ok(source_db), Ok(target_db)) => {
                let mut ready = true;
                if same_database(&source_db, &target_db).await.map_err(transfer)? {
                    blockers.push(errors::same_database(&target_placement.name));
                    ready = false;
                }
                for (placement, database) in
                    [(&source_placement, &source_db), (&target_placement, &target_db)]
                {
                    let pending = self.setup.pending(database).await.map_err(|error| {
                        tenancy::tenant_move_unreachable(&placement.name, &error.to_string())
                    })?;
                    if pending > 0 {
                        blockers.push(errors::schema_differs(&placement.name, pending));
                        ready = false;
                    }
                }
                ready.then_some((source_db, target_db))
            }
            (source_db, target_db) => {
                blockers.extend(source_db.err());
                blockers.extend(target_db.err());
                None
            }
        };
        Ok(Prepared {
            kind: spec.kind,
            source,
            target_id,
            target_slug,
            org: OrgId::from_uuid(org),
            placement: target_placement,
            blockers,
            ended,
            databases,
        })
    }

    /// The tenant-level tables of both databases.
    pub(super) async fn tables(
        &self,
        source: &Database,
        target: &Database,
        run: bool,
    ) -> Result<TenantTables, Error> {
        // Module đang tắt cũng đi theo nhánh (chế độ "nghỉ"). Lượt chạy thật đưa bảng của nó ở hai
        // đầu về cùng migration; kế hoạch (dry run) không đổi schema, chỉ đọc module tắt có bảng ở cả hai đầu.
        let (modules, control_plane) = if run {
            self.setup.prepare_dormant(source, target).await?;
            self.setup.tenant_tables()?
        } else {
            let (_, control_plane) = self.setup.tenant_tables()?;
            (self.setup.dry_run_modules(source, target).await?.0, control_plane)
        };
        TenantTables::read(source, target, &modules, &control_plane).await.map_err(transfer)
    }

    /// The tables of both databases, what each table does, and the context of the run. `occupied`: the one-row-per-tenant
    /// tables where the receiving tenant of a merge has its own row, kept since the freeze step; `None` looks at `target`
    /// now.
    pub(super) async fn resolve(
        &self,
        id: Uuid,
        prepared: &Prepared,
        (source, target): (&Database, &Database),
        run: bool,
        occupied: Option<&BTreeSet<String>>,
    ) -> Result<(TenantTables, Resolution, RelocationContext), Error> {
        let tables = self.tables(source, target, run).await?;
        let policies = self.setup.policies()?;
        let occupied = match occupied {
            Some(occupied) => occupied.clone(),
            None if prepared.kind == RelocationKind::Merge => {
                let receiving = TenantId::from_uuid(prepared.target_id);
                super::combine::occupied(&policies, &tables, target, receiving).await?
            }
            None => BTreeSet::new(),
        };
        let resolution = self.resolve_in(prepared, source, &tables, &occupied, None).await?;
        let context = Self::context(id, prepared, source, target, resolution.travel.clone());
        Ok((tables, resolution, context))
    }

    /// What each of `tables` does. `known`: what travels in tables read apart from these.
    async fn resolve_in(
        &self,
        prepared: &Prepared,
        source: &Database,
        tables: &TenantTables,
        occupied: &BTreeSet<String>,
        known: Option<&Travel>,
    ) -> Result<Resolution, Error> {
        let tenant = TenantId::from_uuid(prepared.source.id);
        let branch = match prepared.kind {
            RelocationKind::Split => plan::branch(source, tenant, prepared.org).await?,
            RelocationKind::Merge => Vec::new(),
        };
        let asked = Asked {
            kind: prepared.kind,
            source: tenant,
            org: prepared.org,
            database: source,
            occupied,
            named: &NamedRecords::default(),
        };
        self.setup.policies()?.resolve_all(tables, asked, &branch, known).await
    }

    /// The context of run `id`, with what travels (split).
    fn context(
        id: Uuid,
        prepared: &Prepared,
        source: &Database,
        target: &Database,
        travel: Travel,
    ) -> RelocationContext {
        let source_tenant = TenantId::from_uuid(prepared.source.id);
        let receiving = TenantId::from_uuid(prepared.target_id);
        let context = RelocationContext::new(
            id,
            prepared.kind,
            source_tenant,
            receiving,
            source.clone(),
            target.clone(),
            prepared.org,
            travel,
        );
        if prepared.kind == RelocationKind::Split {
            return context;
        }
        let slug = prepared.target_slug.clone();
        context.receiving(crate::tenancy::TenantContext::new(
            receiving,
            slug.clone(),
            slug,
            TenantStatus::Active,
            crate::tenancy::PlacementId::from_uuid(prepared.placement.id),
            target.clone(),
        ))
    }

    /// The plan of the tables (when both databases are usable).
    pub(super) async fn report(&self, prepared: &Prepared) -> Result<Option<Report>, Error> {
        let Some((source, target)) = &prepared.databases else { return Ok(None) };
        // Khai báo thiếu hay sai của module: chỉ báo lý do chặn, không đếm gì — điều kiện dựng từ khai báo sai (cột không
        // có thật) là câu SQL hỏng ở Postgres và con số bịa ở SQLite.
        let policies = self.setup.policies()?;
        let (_, source_only) = self.setup.dry_run_modules(source, target).await?;
        let (_, control_plane) = self.setup.tenant_tables()?;
        let only = TenantTables::read(source, source, &source_only, &control_plane)
            .await
            .map_err(transfer)?;
        let tables = self.tables(source, target, false).await?;
        let mut undeclared = self.declaration_refusals(&policies, &tables, source).await?;
        undeclared.extend(self.declaration_refusals(&policies, &only, source).await?);
        if !undeclared.is_empty() {
            return Ok(Some(Report {
                tables: Vec::new(),
                conflicts: Vec::new(),
                warnings: Vec::new(),
                refusals: undeclared,
            }));
        }
        let (tables, mut resolution, mut context) =
            self.resolve(Uuid::nil(), prepared, (source, target), false, None).await?;
        // Module tắt chỉ có bảng ở nguồn: đọc riêng, nhưng bản ghi của nó cũng kéo theo thứ của module khác (file gắn vào
        // nó) và ngược lại. Hỏi qua lại tới khi không thêm gì; tập chỉ lớn lên nên vòng lặp dừng.
        let none = BTreeSet::new();
        let mut apart = None;
        while !source_only.is_empty() {
            let found =
                self.resolve_in(prepared, source, &only, &none, Some(&resolution.travel)).await?;
            let settled = found.travel == resolution.travel;
            if !settled {
                resolution =
                    self.resolve_in(prepared, source, &tables, &none, Some(&found.travel)).await?;
                context =
                    Self::context(Uuid::nil(), prepared, source, target, resolution.travel.clone());
            }
            apart = Some(found);
            if settled {
                break;
            }
        }
        let Resolution { mut resolved, named, .. } = resolution;
        // Ánh xạ của lượt gộp bị từ chối (dòng đích không có, sai hợp đồng) là lý do chặn, kế hoạch vẫn báo phần còn
        // lại; không hỏi được (database…) là lỗi.
        let retained = self.setup.retained()?;
        // Trên bản sao: ánh xạ bị từ chối ở khai báo sau không để lại phần đã áp của khai báo trước (số dòng, xung đột
        // giả trong kế hoạch).
        let mut remapped = resolved.clone();
        let refused = match policies
            .apply_remaps(&tables, &mut remapped, &mut context, None, &retained)
            .await
        {
            Err(error) if super::remap::is_refusal(&error) => Some(error),
            other => {
                other?;
                resolved = remapped;
                None
            }
        };
        let narrowed =
            policies.apply_narrowing(&tables, &mut resolved, &mut context, &retained).await?;
        let mut report =
            plan::report(&policies, &tables, &resolved, &context, &named, &retained).await?;
        report.refusals = policies.refusals(&context).await?;
        if let Some(error) = refused {
            report.refusals.insert(0, error);
        }
        report.warnings.extend(narrowed);
        report.warnings.extend(policies.split_warnings(&context).await?);
        report.warnings.extend(super::kernel_tables::settings_left_out(&tables, &context).await?);
        report.warnings.extend(super::shares::warnings(&tables, &context).await?);
        for (table, map) in &context.remaps().tables {
            report.warnings.push(super::RelocationWarning {
                table: table.clone(),
                code: "relocation_merge_remap".to_owned(),
                message: format!(
                    "{} rows of `{table}` of the merged tenant map onto rows the receiving tenant already has; they \
                     and the rows that follow them are not copied (the receiving tenant's rows and their children \
                     win), and what points to them is pointed to the receiving tenant's rows.",
                    map.len()
                ),
            });
        }
        // Module tắt chỉ có bảng ở nguồn (chế độ "nghỉ"): kế hoạch không tạo bảng ở đích, chỉ đếm dòng ở nguồn.
        // Đích chưa có bảng nào của module này: không dòng nào ở khách nhận.
        if let Some(Resolution { resolved, named, .. }) = apart {
            plan::source_only(&policies, &only, &resolved, &context, &named, &mut report).await?;
        }
        Ok(Some(report))
    }
}
