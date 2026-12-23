//! The plan of one split / merge run (dry run): the row count per table, and the **conflicts** found before
//! copying: references that cross the boundary (by foreign key within a module) and unique values that
//! already exist at the receiving tenant. Changes nothing.

use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::policy::{Mode, Policies, Resolved, Treatment};
use super::{
    RelocationConflict, RelocationContext, RelocationKind, RelocationTable, RelocationWarning,
};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};
use crate::transfer::{
    TableKind, TenantTables, TransferError, foreign_keys, primary_key, tenant_is, unique_indexes,
};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// The tenant column: not compared in keys (changing the tenant is intentional).
const TENANT: &str = "tenant_id";

/// Every node of branch `org` in the tree of tenant `tenant` (including itself).
pub(crate) async fn branch(
    database: &Database,
    tenant: TenantId,
    org: OrgId,
) -> Result<Vec<Uuid>, Error> {
    let nodes =
        crate::tenancy::OrgTree::descendants(&crate::db::Raw::of(database.write()), tenant, &[org])
            .await?;
    Ok(nodes.into_iter().map(|node| node.as_uuid()).collect())
}

/// Primary keys of the rows going / being copied (tables with a UUID `id` column) together with the
/// branch's nodes, so a `Custom` table knows what goes along (audit, number sequences).
pub(crate) async fn moved_ids(
    tables: &TenantTables,
    resolved: &[Resolved],
    source: &Database,
    branch: &[Uuid],
) -> Result<HashSet<Uuid>, Error> {
    let mut moved: HashSet<Uuid> = branch.iter().copied().collect();
    for table in resolved {
        let Treatment::Select { condition, .. } = &table.treatment else { continue };
        if !tables.is_uuid_column(&table.table, "id") {
            continue;
        }
        let ids = tables
            .values(source.write(), &table.table, &["id".to_owned()], condition.clone())
            .await
            .map_err(transfer)?;
        moved.extend(ids.into_iter().filter_map(|row| row[0].as_deref()?.parse::<Uuid>().ok()));
    }
    Ok(moved)
}

/// The condition "due rows still waiting" of a job queue of tenant `tenant`, before the turned-off modules are
/// taken out ([`Policies::pending`](super::policy::Policies::pending)).
pub(super) fn pending(kind: TableKind, tenant: TenantId) -> Condition {
    let condition = tenant_is(tenant).add(Expr::col(Alias::new("failed_at")).is_null());
    match kind {
        TableKind::Jobs => condition
            .add(Expr::col(Alias::new("completed_at")).is_null())
            .add(Expr::col(Alias::new("run_at")).lte(Timestamp::now())),
        _ => condition.add(Expr::col(Alias::new("delivered_at")).is_null()),
    }
}

/// Warns when queue `name` of a turned-off module holds work of `tenant` that never runs while the module is off
/// (old jobs, undelivered events): the run marks it failed instead of waiting for it.
async fn warn_left_behind(
    policies: &Policies,
    tables: &TenantTables,
    name: &str,
    source: &Database,
    tenant: TenantId,
    report: &mut Report,
) -> Result<(), Error> {
    let Some(condition) = policies.left_behind(name, tables.kind(name), tenant) else {
        return Ok(());
    };
    let rows = tables.count_matching(source, name, condition).await.map_err(transfer)?;
    if rows > 0 {
        report.warnings.push(RelocationWarning {
            table: name.to_owned(),
            code: "relocation_dormant_queue".to_owned(),
            message: format!(
                "`{name}` holds {rows} job(s) or event(s) of a module that is turned off; they never run while it \
                 is off, so the run marks all of them failed (dead-letter queue) instead of waiting for them, whichever side \
                 their data ends up on."
            ),
        });
    }
    Ok(())
}

/// Whether the clean step of a merge keeps the rows of `table` at the merged tenant: tables retained by law
/// (`retained`), the tenant's keys (rows still kept may be sealed with them) and queues (unfinished work becomes dead
/// letters). Every other row of the merged tenant is deleted.
pub(crate) fn kept_on_merge(tables: &TenantTables, retained: &[&'static str], table: &str) -> bool {
    retained.contains(&table)
        || tables.kind(table) != TableKind::Data
        || [crate::security::keys::schema::TENANT_KEYS, crate::security::keys::schema::DATA_KEYS]
            .contains(&table)
}

/// The plan result for every table.
pub(crate) struct Report {
    pub(crate) tables: Vec<RelocationTable>,
    pub(crate) conflicts: Vec<RelocationConflict>,
    pub(crate) warnings: Vec<RelocationWarning>,
    /// Why the run cannot go, from the modules' checks ([`super::RelocationCheck`]).
    pub(crate) refusals: Vec<Error>,
}

/// Builds the plan for the `resolved` tables of run `context`.
pub(crate) async fn report(
    policies: &Policies,
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    retained: &[&'static str],
) -> Result<Report, Error> {
    // Dòng ở lại mà cha đi chỉ là xung đột khi dòng đó còn sau bước dọn: lượt tách (khách nguồn còn), lượt gộp chỉ bảng
    // bước dọn giữ (bảng không giữ bị xoá trước bảng đã đi, kể cả token có cascade).
    let split = context.kind() == RelocationKind::Split;
    let outlives = |table: &str| split || kept_on_merge(tables, retained, table);
    let (source, target) = (context.source(), context.target());
    let mut report = Report {
        tables: Vec::new(),
        conflicts: Vec::new(),
        warnings: Vec::new(),
        refusals: Vec::new(),
    };
    let by_name: HashMap<&str, &Resolved> =
        resolved.iter().map(|table| (table.table.as_str(), table)).collect();
    for table in resolved {
        let name = table.table.as_str();
        // Hàng đợi và bảng phụ của kernel không cần báo; bảng không chắc thì chặn (`declared.rs`), không chỉ báo.
        if table.inferred && table.policy == "by_org" {
            report.warnings.push(RelocationWarning {
                table: name.to_owned(),
                code: "relocation_policy_inferred".to_owned(),
                message: format!(
                    "No module declares how `{name}` moves; its rows go with their organization unit (`{}`).",
                    table.policy
                ),
            });
        }
        let (action, rows, existing) = match &table.treatment {
            Treatment::Select { mode, condition } => {
                let rows = tables
                    .count_matching(source, name, condition.clone())
                    .await
                    .map_err(transfer)?;
                let keys = Keys::read(tables, name, source, target, condition, context).await?;
                report.conflicts.extend(keys.blocking(name));
                report.conflicts.extend(keys.both_have_the_row(name));
                let action = if *mode == Mode::Move { "move" } else { "copy" };
                let existing = keys.existing();
                // Khoá tự nhiên (tên, mã): cùng khoá không có nghĩa cùng một dòng, giá trị hai bên có thể khác.
                let natural = !keys.keyed_by_tenant_only
                    && !keys.pk.iter().any(|column| tables.is_uuid_column(name, column));
                if natural && existing > 0 {
                    report.warnings.push(RelocationWarning {
                        table: name.to_owned(),
                        code: "relocation_rows_existing".to_owned(),
                        message: format!(
                            "The receiving tenant already has {existing} of the rows of `{name}` by key ({}): its \
                             values stay, those of the merged tenant are dropped.",
                            keys.pk.join(", ")
                        ),
                    });
                }
                (action, rows, existing)
            }
            Treatment::Leave => {
                let rows = tables
                    .count_matching(source, name, tenant_is(context.source_tenant()))
                    .await
                    .map_err(transfer)?;
                ("stay", rows, 0)
            }
            Treatment::Drain => {
                let rows = tables
                    .count_matching(
                        source,
                        name,
                        policies.pending(name, tables.kind(name), context.source_tenant()),
                    )
                    .await
                    .map_err(transfer)?;
                warn_left_behind(
                    policies,
                    tables,
                    name,
                    source,
                    context.source_tenant(),
                    &mut report,
                )
                .await?;
                ("drain", rows, 0)
            }
            Treatment::Handled => ("custom", 0, 0),
            Treatment::Drop | Treatment::Combine(_) => {
                let rows = tables
                    .count_matching(source, name, tenant_is(context.source_tenant()))
                    .await
                    .map_err(transfer)?;
                let combine = matches!(table.treatment, Treatment::Combine(_));
                (if combine { "combine" } else { "drop" }, rows, u64::from(table.occupied))
            }
            Treatment::Custom(handler) => {
                let planned = handler.plan(context).await?;
                report.conflicts.extend(planned.conflicts);
                report.warnings.extend(planned.warnings.into_iter().map(|message| {
                    RelocationWarning { table: name.to_owned(), code: "custom".to_owned(), message }
                }));
                ("custom", planned.rows, 0)
            }
        };
        if let Some(dropped) = &table.dropped {
            let rows =
                tables.count_matching(source, name, dropped.clone()).await.map_err(transfer)?;
            if rows > 0 {
                report.warnings.push(RelocationWarning {
                    table: name.to_owned(),
                    code: "relocation_rows_dropped".to_owned(),
                    message: format!(
                        "{rows} row(s) of `{name}` of the merged tenant are dropped: the receiving tenant keeps \
                         its own (one row per tenant, or rows that follow such a row)."
                    ),
                });
            }
        }
        report.tables.push(RelocationTable {
            table: name.to_owned(),
            policy: table.policy.to_owned(),
            action: action.to_owned(),
            rows,
            existing,
        });
        report
            .conflicts
            .extend(reference_conflicts(tables, table, &by_name, context, &outlives).await?);
    }
    Ok(report)
}

/// Unique and reference conflicts of a merge (as [`report`] lists them; tables of custom handlers aside):
/// the freeze step checks them again once the receiving tenant of a merge stopped taking writes, since a row it wrote
/// after the plan can collide with a row going, and the copy would then skip that row and the verify step never pass.
pub(crate) async fn conflicts(
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    retained: &[&'static str],
) -> Result<Vec<RelocationConflict>, Error> {
    let outlives = |table: &str| kept_on_merge(tables, retained, table);
    let (source, target) = (context.source(), context.target());
    let by_name: HashMap<&str, &Resolved> =
        resolved.iter().map(|table| (table.table.as_str(), table)).collect();
    let mut found = Vec::new();
    for table in resolved {
        let name = table.table.as_str();
        if let Treatment::Select { condition, .. } = &table.treatment {
            let keys = Keys::read(tables, name, source, target, condition, context).await?;
            found.extend(keys.blocking(name));
            found.extend(keys.both_have_the_row(name));
        }
        // Dòng đi mà cha không đi (bước chép sẽ lỗi khoá ngoại mãi), và dòng ở lại mà cha đi của bảng bước dọn giữ (lỗi
        // khoá ngoại ở bước dọn, hay cascade xoá dòng luật bắt giữ). Bảng không giữ thì bước dọn xoá trước, không kẹt.
        found.extend(reference_conflicts(tables, table, &by_name, context, &outlives).await?);
    }
    Ok(found)
}

/// Of the primary keys `keys` (columns `pk`, without `tenant_id`), those that rows of `table` within `scope` hold,
/// read through `connection`. Looked up in batches by the first UUID column of the key (`IN`), not by reading every row
/// of `scope`; a key without a UUID column (not how modules declare tables) reads `scope` whole.
pub(crate) async fn held<C: sea_orm::ConnectionTrait>(
    tables: &TenantTables,
    connection: &C,
    table: &str,
    pk: &[String],
    keys: &[Vec<Option<String>>],
    scope: Condition,
) -> Result<HashSet<Vec<Option<String>>>, Error> {
    let wanted: HashSet<&Vec<Option<String>>> = keys.iter().collect();
    let keep = |rows: Vec<Vec<Option<String>>>| {
        rows.into_iter().filter(|row| wanted.contains(row)).collect::<Vec<_>>()
    };
    let Some(position) = pk.iter().position(|column| tables.is_uuid_column(table, column)) else {
        let rows = tables.values(connection, table, pk, scope).await.map_err(transfer)?;
        return Ok(keep(rows).into_iter().collect());
    };
    let column = pk[position].as_str();
    let mut ids: Vec<Uuid> =
        keys.iter().filter_map(|key| key.get(position).cloned().flatten()?.parse().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut found = HashSet::new();
    for chunk in ids.chunks(500) {
        let batch = Condition::all()
            .add(scope.clone())
            .add(Expr::col(Alias::new(column)).is_in(chunk.iter().copied()));
        let rows = tables.values(connection, table, pk, batch).await.map_err(transfer)?;
        found.extend(keep(rows));
    }
    Ok(found)
}

/// Rows of `table` going (`condition`) that the target cannot take: a primary key or a unique value another tenant
/// holds there (the copy step checks every table before writing anything).
pub(crate) async fn refused_rows(
    tables: &TenantTables,
    table: &str,
    condition: &Condition,
    context: &RelocationContext,
) -> Result<u64, Error> {
    let keys =
        Keys::read(tables, table, context.source(), context.target(), condition, context).await?;
    Ok(keys.blocking(table).iter().map(|conflict| conflict.count).sum())
}

/// Rows of the `resolved` tables of turned-off modules that have tables only at the source (dry run, dormant
/// mode): counted at `source` only — the target has no table yet, so nothing exists there and nothing can
/// conflict; a real run creates the tables at the target first.
pub(crate) async fn source_only(
    policies: &Policies,
    tables: &TenantTables,
    resolved: &[Resolved],
    source: &Database,
    tenant: TenantId,
    report: &mut Report,
) -> Result<(), Error> {
    for table in resolved {
        let name = table.table.as_str();
        if matches!(table.treatment, Treatment::Drain) {
            warn_left_behind(policies, tables, name, source, tenant, report).await?;
        }
        let (action, condition) = match &table.treatment {
            Treatment::Select { mode, condition } => {
                (if *mode == Mode::Move { "move" } else { "copy" }, Some(condition.clone()))
            }
            Treatment::Leave => ("stay", Some(tenant_is(tenant))),
            Treatment::Drop => ("drop", Some(tenant_is(tenant))),
            Treatment::Combine(_) => ("combine", Some(tenant_is(tenant))),
            Treatment::Drain => ("drain", Some(policies.pending(name, tables.kind(name), tenant))),
            // Module tắt không đóng góp bộ xử lý riêng (`policy.rs`); có thì không đếm được ở đây.
            Treatment::Handled | Treatment::Custom(_) => ("custom", None),
        };
        let rows = match condition {
            Some(condition) => {
                tables.count_matching(source, name, condition).await.map_err(transfer)?
            }
            None => 0,
        };
        report.tables.push(RelocationTable {
            table: name.to_owned(),
            policy: table.policy.to_owned(),
            action: action.to_owned(),
            rows,
            existing: 0,
        });
    }
    Ok(())
}

/// References that cross the boundary by `child`'s foreign key: a row going whose parent is not at the target,
/// or a row staying past the clean step (`outlives`) whose parent is deleted at the source.
async fn reference_conflicts(
    tables: &TenantTables,
    child: &Resolved,
    by_name: &HashMap<&str, &Resolved>,
    context: &RelocationContext,
    outlives: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<RelocationConflict>, Error> {
    let source = context.source();
    let name = child.table.as_str();
    let mut found = Vec::new();
    let keys = foreign_keys(source.write(), name).await.map_err(transfer)?;
    if keys.is_empty() {
        return Ok(found);
    }
    let pk: Vec<String> = primary_key(source.write(), name)
        .await
        .map_err(transfer)?
        .into_iter()
        .filter(|column| column != TENANT)
        .collect();
    let mine = tenant_is(context.source_tenant());
    for key in keys {
        let Some(parent) = by_name.get(key.parent.as_str()) else { continue };
        let parent_rows = |condition: Condition| {
            Expr::col(Alias::new(key.column.as_str())).in_subquery(
                Query::select()
                    .column(Alias::new(key.parent_column.as_str()))
                    .from(Alias::new(key.parent.as_str()))
                    .cond_where(condition)
                    .to_owned(),
            )
        };
        // Dòng đi mà cha không đi theo (cũng không được chép).
        if let Treatment::Select { condition, .. } = &child.treatment {
            let mut orphans =
                condition.clone().add(Expr::col(Alias::new(key.column.as_str())).is_not_null());
            if let Treatment::Select { condition: parent_condition, .. } = &parent.treatment {
                orphans = orphans.add(parent_rows(parent_condition.clone()).not());
            }
            // Tham chiếu được viết lại sang dòng của khách nhận (`merge_remap`): không mồ côi.
            for rewritten in context.remaps().columns(name) {
                if rewritten.column == key.column && rewritten.points_to == key.parent {
                    orphans = orphans.add(
                        Expr::col(Alias::new(rewritten.column.as_str()))
                            .is_not_in(rewritten.map.keys().copied()),
                    );
                }
            }
            let rows = tables.values(source.write(), name, &pk, orphans).await.map_err(transfer)?;
            if !rows.is_empty() {
                found.push(RelocationConflict::new(
                    name,
                    "reference",
                    format!(
                        "Rows of `{name}` would go while the row of `{}` they point to (column \
                         `{}`) stays.",
                        key.parent, key.column
                    ),
                    rows.iter().map(|row| join(row)).collect(),
                ));
            }
        }
        // Dòng ở lại (còn sau bước dọn: `outlives`) mà cha bị xoá ở nguồn.
        // Bước dọn của lượt gộp xoá mọi dòng của bảng cha không được giữ, kể cả dòng không sang.
        let parent_gone = match &parent.treatment {
            Treatment::Select { mode: Mode::Move, condition } => Some(condition.clone()),
            Treatment::Leave | Treatment::Drop | Treatment::Combine(_)
                if !outlives(&key.parent) =>
            {
                Some(mine.clone())
            }
            _ => None,
        };
        if outlives(name)
            && let Some(parent_condition) = &parent_gone
        {
            // Cha "bị xoá ở nguồn" gồm cả dòng `merge_remap` bỏ (không chép mà bước dọn vẫn xoá).
            let gone = |table: &str, condition: &Condition| {
                let mut gone = Condition::any().add(condition.clone());
                if let Some(dropped) = context.remaps().dropped.get(table) {
                    gone = gone.add(dropped.clone());
                }
                gone
            };
            let referring = tables
                .values(
                    source.write(),
                    name,
                    &pk,
                    mine.clone().add(parent_rows(gone(&key.parent, parent_condition))),
                )
                .await
                .map_err(transfer)?;
            // Dòng con cũng đi (hay bị `merge_remap` bỏ cùng cha: bước dọn xoá nó) thì không phải "ở lại".
            let leaving: HashSet<Vec<Option<String>>> = match &child.treatment {
                Treatment::Select { mode: Mode::Move, condition } => tables
                    .values(source.write(), name, &pk, gone(name, condition))
                    .await
                    .map_err(transfer)?
                    .into_iter()
                    .collect(),
                _ => HashSet::new(),
            };
            let staying: Vec<String> = referring
                .iter()
                .filter(|row| !leaving.contains(*row))
                .map(|row| join(row))
                .collect();
            if !staying.is_empty() {
                found.push(RelocationConflict::new(
                    name,
                    "reference",
                    format!(
                        "Rows of `{name}` would stay while the row of `{}` they point to (column \
                         `{}`) goes.",
                        key.parent, key.column
                    ),
                    staying,
                ));
            }
        }
    }
    Ok(found)
}

fn join(values: &[Option<String>]) -> String {
    values.iter().map(|value| value.as_deref().unwrap_or("null")).collect::<Vec<_>>().join(",")
}

/// A unique index: the columns (without `tenant_id`), value → primary key of the row going at the source,
/// value → primary key of the row already at the target, whether `tenant_id` is part of it, whether it covers live rows
/// only.
type UniqueKeys = (
    Vec<String>,
    Vec<(Vec<String>, Vec<Option<String>>)>,
    HashMap<Vec<String>, Vec<Option<String>>>,
    bool,
    bool,
);

/// The keys of the rows going at the source and of the receiving tenant at the target, to count existing rows
/// and find duplicate uniques.
struct Keys {
    /// Columns of the primary key, without `tenant_id`.
    pk: Vec<String>,
    /// Primary key (without `tenant_id`) of the row going.
    moving: HashSet<Vec<Option<String>>>,
    /// Primary key of the row already at the target.
    existing: HashSet<Vec<Option<String>>>,
    /// Per unique index: (columns, value → primary key at the source, value → primary key at the target).
    unique: Vec<UniqueKeys>,
    /// Primary keys of rows going that another tenant holds at the target database.
    taken: Vec<Vec<Option<String>>>,
    /// The primary key is `tenant_id` alone.
    keyed_by_tenant_only: bool,
}

impl Keys {
    async fn read(
        tables: &TenantTables,
        name: &str,
        source: &Database,
        target: &Database,
        condition: &Condition,
        context: &RelocationContext,
    ) -> Result<Self, Error> {
        let full_pk = primary_key(source.write(), name).await.map_err(transfer)?;
        let keyed_by_tenant = full_pk.iter().any(|column| column == TENANT);
        let pk: Vec<String> = full_pk.into_iter().filter(|column| column != TENANT).collect();
        let target_rows = tenant_is(context.target_tenant());
        // Lượt gộp có `merge_remap`: khoá của dòng nguồn so với đích theo giá trị bước chép sẽ ghi (cột viết lại trỏ
        // dòng của khách nhận) — giá trị viết lại trùng unique / khoá chính ở đích phải lộ ở kế hoạch, không để bước
        // chép bỏ dòng im lặng rồi bước kiểm lệch mãi.
        let remaps = context.remaps();
        let rewrite = |columns: &[String], mut rows: Vec<Vec<Option<String>>>| {
            for row in &mut rows {
                remaps.rewrite_values(name, columns, row);
            }
            rows
        };
        let moving: HashSet<_> = rewrite(
            &pk,
            tables.values(source.write(), name, &pk, condition.clone()).await.map_err(transfer)?,
        )
        .into_iter()
        .collect();
        let existing: HashSet<_> = if moving.is_empty() {
            HashSet::new()
        } else {
            tables
                .values(target.write(), name, &pk, target_rows.clone())
                .await
                .map_err(transfer)?
                .into_iter()
                .collect()
        };
        let mut unique = Vec::new();
        if !moving.is_empty() {
            for index in unique_indexes(source.write(), name).await.map_err(transfer)? {
                let scoped = index.columns.iter().any(|column| column == TENANT);
                // Unique chỉ trên dòng sống (bảng có thùng rác): dòng đã xoá mềm không giữ giá trị, không so.
                let live = |condition: Condition| {
                    if index.live_only {
                        condition.add(Expr::col(Alias::new(crate::db::trash::DELETED_AT)).is_null())
                    } else {
                        condition
                    }
                };
                // Không còn cột nào: unique chỉ trên `tenant_id`, bảng một dòng mỗi khách — mọi dòng cùng một giá trị
                // rỗng, hai khách cùng có dòng (khác khoá chính) là trùng.
                let columns: Vec<String> =
                    index.columns.into_iter().filter(|column| column != TENANT).collect();
                let wanted: Vec<String> = columns.iter().chain(pk.iter()).cloned().collect();
                let split = |rows: Vec<Vec<Option<String>>>| {
                    rows.into_iter()
                        .filter_map(|row| {
                            let (value, key) = row.split_at(columns.len());
                            // NULL không trùng với gì trong unique index.
                            let value: Option<Vec<String>> = value.iter().cloned().collect();
                            Some((value?, key.to_vec()))
                        })
                        .collect::<Vec<_>>()
                };
                let from = split(rewrite(
                    &wanted,
                    tables
                        .values(
                            source.write(),
                            name,
                            &wanted,
                            live(Condition::all().add(condition.clone())),
                        )
                        .await
                        .map_err(transfer)?,
                ));
                let filter = live(if scoped {
                    Condition::all().add(target_rows.clone())
                } else {
                    Condition::all()
                });
                let to: HashMap<_, _> = split(
                    tables.values(target.write(), name, &wanted, filter).await.map_err(transfer)?,
                )
                .into_iter()
                .collect();
                unique.push((columns, from, to, scoped, index.live_only));
            }
        }
        // Khoá chính không gồm `tenant_id`: dòng cùng khoá của KHÁCH KHÁC ở database đích (bản sao giữ lại khi tách, rồi
        // gộp vào khách thứ ba trên database đó) — bước chép không ghi được dòng đó.
        let taken = if !moving.is_empty() && !keyed_by_tenant {
            let keys: Vec<_> = moving.iter().cloned().collect();
            let mut taken: Vec<_> =
                held(tables, target.write(), name, &pk, &keys, target_rows.clone().not())
                    .await?
                    .into_iter()
                    .collect();
            taken.sort();
            taken
        } else {
            Vec::new()
        };
        let keyed_by_tenant_only = pk.is_empty();
        Ok(Keys { pk, moving, existing, unique, taken, keyed_by_tenant_only })
    }

    /// Rows going whose primary key already exists at the target.
    fn existing(&self) -> u64 {
        self.moving.intersection(&self.existing).count() as u64
    }

    /// Rows going that cannot be written at the target: a unique value or (`taken`) a primary key held there.
    fn blocking(&self, name: &str) -> Vec<RelocationConflict> {
        let mut found = self.unique_conflicts(name);
        if !self.taken.is_empty() {
            found.push(RelocationConflict::new(
                name,
                "taken",
                format!(
                    "Another tenant of the target database already holds rows of `{name}` with the same key (a copy \
                     kept when a tenant was split); they cannot be written there."
                ),
                self.taken.iter().map(|key| join(key)).collect(),
            ));
        }
        found
    }

    /// Both tenants have a row of a table whose primary key is `tenant_id` alone, which the copy would skip as "the same
    /// row". Not part of [`blocking`](Self::blocking): the copy step runs again after its rows are committed, and the
    /// row it wrote itself cannot be told apart from one of the receiving tenant.
    fn both_have_the_row(&self, name: &str) -> Option<RelocationConflict> {
        (self.keyed_by_tenant_only && self.existing() > 0)
            .then(|| one_per_tenant_conflict(name, vec![String::new()]))
    }

    fn unique_conflicts(&self, name: &str) -> Vec<RelocationConflict> {
        let mut found = Vec::new();
        for (columns, from, to, scoped, live_only) in &self.unique {
            let rows: Vec<String> = from
                .iter()
                .filter(|(value, key)| to.get(value).is_some_and(|other| other != key))
                .map(|(value, key)| format!("{} ({})", join(key), value.join(",")))
                .collect();
            if columns.is_empty() && !rows.is_empty() {
                found.push(if *live_only {
                    // Thùng rác giữ được nhiều dòng của một khách: không phải bảng `one_per_tenant`, người vận hành chọn.
                    let message = format!(
                        "Both tenants have a live row of `{name}`, which allows one per tenant; delete it on one \
                         side first."
                    );
                    RelocationConflict::new(name, "unique", message, rows)
                } else {
                    one_per_tenant_conflict(name, rows)
                });
            } else if !rows.is_empty() {
                // Unique không gồm `tenant_id`: dòng giữ giá trị có thể của khách khác ở database đích.
                let message = if *scoped {
                    format!(
                        "The target tenant already has rows of `{name}` with the same `{}`; rename \
                         them on one side first.",
                        columns.join(", ")
                    )
                } else {
                    format!(
                        "Rows of `{name}` at the target database (of any tenant) already hold the same `{}`, \
                         unique across tenants; change them on one side first.",
                        columns.join(", ")
                    )
                };
                found.push(RelocationConflict::new(name, "unique", message, rows));
            }
        }
        found
    }
}

/// Both tenants of a merge have their row of `name`, a table with one row per tenant declared as ordinary rows.
fn one_per_tenant_conflict(name: &str, rows: Vec<String>) -> RelocationConflict {
    RelocationConflict::new(
        name,
        "one_per_tenant",
        format!(
            "Both tenants have their row of `{name}`, which holds one row per tenant: the module has to say which one \
             stays (`Relocation::one_per_tenant`) or how they combine (`Relocation::one_per_tenant_combined`)."
        ),
        rows,
    )
}
