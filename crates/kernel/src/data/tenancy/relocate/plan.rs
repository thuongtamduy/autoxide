//! The plan of one split / merge run (dry run): the row count per table, and the **conflicts** found before
//! copying: references that cross the boundary (by foreign key within a module) and unique values that
//! already exist at the receiving tenant. Changes nothing.

use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::jobs::Waiting;
use super::keys::{Keys, TENANT, join};
use super::policy::{Mode, Policies, Resolved, Treatment};
use super::records::NamedRecords;
use super::{
    RelocationConflict, RelocationContext, RelocationKind, RelocationTable, RelocationWarning,
};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};
use crate::transfer::{
    TableKind, TenantTables, TransferError, foreign_keys, primary_key, tenant_is,
};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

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

/// The condition "due rows still waiting" of a job queue of tenant `tenant` (jobs that failed for good and are not ended
/// yet count too), before the turned-off modules are taken out ([`Policies::pending`](super::policy::Policies::pending)).
pub(super) fn pending(kind: TableKind, tenant: TenantId) -> Condition {
    let failed = Expr::col(Alias::new("failed_at"));
    match kind {
        TableKind::Jobs => {
            let due = Condition::all()
                .add(failed.clone().is_null())
                .add(Expr::col(Alias::new("run_at")).lte(Timestamp::now()));
            // Hỏng hẳn mà còn dấu giữ: móc `gave_up` chưa chạy xong. Khách bị gộp thì sau đó không ai kết thúc nó nữa.
            let unended = Condition::all()
                .add(failed.is_not_null())
                .add(Expr::col(Alias::new("claimed_until")).is_not_null());
            tenant_is(tenant)
                .add(Expr::col(Alias::new("completed_at")).is_null())
                .add(Condition::any().add(due).add(unended))
        }
        _ => tenant_is(tenant)
            .add(failed.is_null())
            .add(Expr::col(Alias::new("delivered_at")).is_null()),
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
    named: &NamedRecords,
    retained: &[&'static str],
) -> Result<Report, Error> {
    // Dòng ở lại mà cha đi chỉ là xung đột khi dòng đó còn sau bước dọn: lượt tách (khách nguồn còn), lượt gộp chỉ bảng
    // bước dọn giữ (bảng không giữ bị xoá trước bảng đã đi, kể cả token có cascade).
    let split = context.kind() == RelocationKind::Split;
    let outlives = |table: &str| split || kept_on_merge(tables, retained, table);
    let source = context.source();
    let mut report = Report {
        tables: Vec::new(),
        conflicts: Vec::new(),
        warnings: Vec::new(),
        refusals: Vec::new(),
    };
    let by_name: HashMap<&str, &Resolved> =
        resolved.iter().map(|table| (table.table.as_str(), table)).collect();
    let waiting = policies.waiting_jobs(tables, resolved, context, true).await?;
    report.warnings.extend(unknown_records(named));
    for table in resolved {
        let name = table.table.as_str();
        let (mut kept, mut scheduled) = (0, 0);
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
            Treatment::Select { mode, condition, .. } => {
                let rows = tables
                    .count_matching(source, name, condition.clone())
                    .await
                    .map_err(transfer)?;
                kept = rows - leaving(tables, table, source, rows).await?;
                report
                    .warnings
                    .extend(shared_elsewhere(policies, tables, table, &by_name, context).await?);
                let keys = Keys::read(tables, table, condition, context).await?;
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
                scheduled = note_waiting(&waiting, name, context, &mut report);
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
            kept,
            scheduled,
        });
        report
            .conflicts
            .extend(reference_conflicts(tables, table, &by_name, context, &outlives).await?);
    }
    Ok(report)
}

/// The jobs of `queue` that wait for a later time and travel, noting in `report` what the module does not say.
fn note_waiting(
    waiting: &[Waiting],
    queue: &str,
    context: &RelocationContext,
    report: &mut Report,
) -> u64 {
    let Some(waiting) = waiting.iter().find(|waiting| waiting.queue == queue) else { return 0 };
    report.warnings.extend(waiting.warnings(context.kind()));
    waiting.going.len() as u64
}

/// Of the `rows` of `table` that travel, how many leave the source.
async fn leaving(
    tables: &TenantTables,
    table: &Resolved,
    source: &Database,
    rows: u64,
) -> Result<u64, Error> {
    match (&table.treatment, table.treatment.leaving()) {
        (Treatment::Select { leaving: Some(_), .. }, Some(gone)) => {
            tables.count_matching(source, &table.table, gone.clone()).await.map_err(transfer)
        }
        // Chép cả bảng: `copy` đã nói khách nguồn giữ hết.
        _ => Ok(rows),
    }
}

/// Split: rows that name a record nobody can tell the fate of.
fn unknown_records(named: &NamedRecords) -> Vec<RelocationWarning> {
    let mut warnings: Vec<RelocationWarning> = named
        .unknown()
        .map(|(table, records)| {
            RelocationWarning::new(
                table,
                "relocation_records_unknown",
                format!(
                    "Rows of `{table}` name {records} record(s) without a UUID, so nobody can tell whether those \
                     records go: their rows stay with the source tenant."
                ),
            )
        })
        .collect();
    warnings.sort_by(|a, b| a.table.cmp(&b.table));
    warnings
}

/// Split: rows that go and point to a row of the shared table `table` that neither goes nor is copied, because a unit of
/// another branch holds it.
async fn shared_elsewhere(
    policies: &Policies,
    tables: &TenantTables,
    table: &Resolved,
    by_name: &HashMap<&str, &Resolved>,
    context: &RelocationContext,
) -> Result<Vec<RelocationWarning>, Error> {
    let name = table.table.as_str();
    let mut warnings = Vec::new();
    let (
        RelocationKind::Split,
        Some(super::TablePolicy::SharedFromAbove { parent, used_by, .. }),
        Treatment::Select { condition: comes, .. },
    ) = (context.kind(), policies.tables.get(name), &table.treatment)
    else {
        return Ok(warnings);
    };
    let own = parent.map(|parent| (name, parent));
    for (user, column) in used_by.iter().map(|(user, column)| (*user, *column)).chain(own) {
        let Some(Treatment::Select { condition, .. }) =
            by_name.get(user).map(|table| &table.treatment)
        else {
            continue;
        };
        let ids = |condition: Condition| {
            Query::select()
                .column(Alias::new("id"))
                .from(Alias::new(name))
                .cond_where(condition)
                .to_owned()
        };
        let column = || Expr::col(Alias::new(column));
        let lost = Condition::all()
            .add(condition.clone())
            .add(column().in_subquery(ids(tenant_is(context.source_tenant()))))
            .add(column().in_subquery(ids(comes.clone())).not());
        let rows = tables.count_matching(context.source(), user, lost).await.map_err(transfer)?;
        if rows > 0 {
            warnings.push(RelocationWarning::new(
                name,
                "relocation_shared_elsewhere",
                format!(
                    "{rows} row(s) of `{user}` that go point to rows of `{name}` held by a unit of another branch, which \
                     stay: the new tenant will not find them. Point those rows to something else first if it matters."
                ),
            ));
        }
    }
    Ok(warnings)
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
    let by_name: HashMap<&str, &Resolved> =
        resolved.iter().map(|table| (table.table.as_str(), table)).collect();
    let mut found = Vec::new();
    for table in resolved {
        let name = table.table.as_str();
        if let Treatment::Select { condition, .. } = &table.treatment {
            let keys = Keys::read(tables, table, condition, context).await?;
            found.extend(keys.blocking(name));
            found.extend(keys.both_have_the_row(name));
        }
        // Dòng đi mà cha không đi (bước chép sẽ lỗi khoá ngoại mãi), và dòng ở lại mà cha đi của bảng bước dọn giữ (lỗi
        // khoá ngoại ở bước dọn, hay cascade xoá dòng luật bắt giữ). Bảng không giữ thì bước dọn xoá trước, không kẹt.
        found.extend(reference_conflicts(tables, table, &by_name, context, &outlives).await?);
    }
    Ok(found)
}

/// Rows of `table` going (`condition`) that the target cannot take: a primary key or a unique value another tenant
/// holds there, or a unique value two of them would share (the copy step checks every table before writing anything).
pub(crate) async fn refused_rows(
    tables: &TenantTables,
    table: &Resolved,
    condition: &Condition,
    context: &RelocationContext,
) -> Result<u64, Error> {
    let keys = Keys::read(tables, table, condition, context).await?;
    Ok(keys.blocking(&table.table).iter().map(|conflict| conflict.count).sum())
}

/// Rows of the `resolved` tables of turned-off modules that have tables only at the source (dry run, dormant
/// mode): counted at `source` only — the target has no table yet, so nothing exists there and nothing can
/// conflict; a real run creates the tables at the target first.
pub(crate) async fn source_only(
    policies: &Policies,
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    named: &NamedRecords,
    report: &mut Report,
) -> Result<(), Error> {
    let (source, tenant) = (context.source(), context.source_tenant());
    let waiting = policies.waiting_jobs(tables, resolved, context, true).await?;
    report.warnings.extend(unknown_records(named));
    for table in resolved {
        let name = table.table.as_str();
        let mut scheduled = 0;
        if matches!(table.treatment, Treatment::Drain) {
            warn_left_behind(policies, tables, name, source, tenant, report).await?;
            scheduled = note_waiting(&waiting, name, context, report);
        }
        let (action, condition) = match &table.treatment {
            Treatment::Select { mode, condition, .. } => {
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
        let kept = rows - leaving(tables, table, source, rows).await?;
        report.tables.push(RelocationTable {
            table: name.to_owned(),
            policy: table.policy.to_owned(),
            action: action.to_owned(),
            rows,
            existing: 0,
            kept,
            scheduled,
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
            Treatment::Select { mode: Mode::Move, .. } => parent.treatment.leaving().cloned(),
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
            let leaving: HashSet<Vec<Option<String>>> = match child.treatment.leaving() {
                Some(condition) => tables
                    .values(source.write(), name, &pk, gone(name, condition))
                    .await
                    .map_err(transfer)?
                    .into_iter()
                    .collect(),
                None => HashSet::new(),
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
