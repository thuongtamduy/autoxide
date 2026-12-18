//! Merge remaps: rows of the merged tenant that the receiving tenant already has as rows of its own (the
//! built-in `admin` role of both tenants…). Declared with [`Relocation::merge_remap`](super::Relocation::merge_remap).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::policy::{Policies, Resolved, Treatment};
use super::{RelocationContext, RelocationKind, TablePolicy};
use crate::error::Error;
use crate::transfer::{TenantTables, tenant_is};

/// Maps rows of one table of the merged tenant onto rows the receiving tenant already has, before a merge copies
/// anything ([`Relocation::merge_remap`](super::Relocation::merge_remap)).
///
/// When it is asked: when the plan is built, at the end of the freeze step, and at the copy and verify steps (both
/// tenants are frozen from the freeze step until the switch, so it must answer the same each time). Not after the
/// switch: the receiving tenant serves again then. Read both tenants through [`RelocationContext::source_snapshot`]
/// and [`RelocationContext::target_snapshot`]; change nothing.
///
/// The answer:
/// - one pair per mapped row: the key is a row of the merged tenant (`context.source_tenant()`), the value a row of the
///   receiving tenant (`context.target_tenant()`), both by column `id`;
/// - one-to-one: two rows mapped onto the same row are refused, as rewritten references could then collide on a unique
///   index (one membership holding both roles). Map one of them and let the other move as it is;
/// - after a split and a merge back, rows shared by ID are already the same row: leave them out (mapping a row onto
///   itself is allowed and changes nothing);
/// - an empty list maps nothing.
///
/// What the kernel does with it, on a merge only:
/// - a mapped row is not copied: the receiving tenant keeps its own row as it is;
/// - the rows that follow it ([`TablePolicy::FollowParent`], at any depth) are not copied either. They are dropped, not
///   merged: the receiving row's own children win (the merged role's extra permissions are lost);
/// - every declared reference to the table is rewritten to the receiving tenant's row while copying: the `references`
///   of `merge_remap`, and the `by_table.by_column` of a [`TablePolicy::Referenced`] on it. Only tables the kernel
///   copies can be rewritten: a reference in a `custom` / `handled_by` / `must_be_empty` table is refused. References
///   held by OTHER modules (they keep IDs without a foreign key) are not rewritten and are left pointing to a row the
///   merge removes: such a module must not keep IDs of a remapped table;
/// - the plan reports neither a `unique` conflict for a mapped row nor a `reference` conflict for a rewritten
///   reference, and warns `relocation_merge_remap` with how many rows map.
///
/// The mapped-to rows must exist at the receiving tenant, or the run is refused (`tenancy.relocation_remap_missing`).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait MergeRemap: Send + Sync {
    /// Pairs `(id of the row at the merged tenant, id of the row at the receiving tenant)`, by column `id` of the
    /// table, one-to-one.
    async fn remap(&self, context: &RelocationContext) -> Result<Vec<(Uuid, Uuid)>, Error>;
}

/// One `merge_remap` declaration.
#[derive(Clone)]
pub(crate) struct RemapDeclaration {
    pub(crate) table: &'static str,
    pub(crate) references: Vec<(&'static str, &'static str)>,
    pub(crate) hook: Arc<dyn MergeRemap>,
}

impl std::fmt::Debug for RemapDeclaration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemapDeclaration")
            .field("table", &self.table)
            .field("references", &self.references)
            .finish_non_exhaustive()
    }
}

/// Row of the merged tenant → row of the receiving tenant.
pub(crate) type IdMap = HashMap<Uuid, Uuid>;

/// A column to rewrite while copying.
#[derive(Debug, Clone)]
pub(crate) struct Rewritten {
    pub(crate) column: String,
    /// The remapped table the column points to.
    pub(crate) points_to: &'static str,
    pub(crate) map: Arc<IdMap>,
}

/// The maps of one merge run: by remapped table, and by referring table the columns to rewrite.
#[derive(Debug, Clone, Default)]
pub(crate) struct Remaps {
    pub(crate) tables: HashMap<String, Arc<IdMap>>,
    pub(crate) columns: HashMap<String, Vec<Rewritten>>,
}

impl Remaps {
    /// Columns of `table` to rewrite.
    pub(crate) fn columns(&self, table: &str) -> &[Rewritten] {
        self.columns.get(table).map_or(&[], Vec::as_slice)
    }
}

/// Error when a module maps rows onto rows the receiving tenant does not have.
fn missing(table: &str, missing: u64) -> Error {
    Error::conflict(
        "tenancy.relocation_remap_missing",
        "{missing} rows of `{table}` of the merged tenant are mapped onto rows the receiving tenant does not \
         have; fix the module's mapping, or recreate those rows at the receiving tenant.",
    )
    .with_param("table", table)
    .with_param("missing", missing)
}

impl Policies {
    /// Whether a merge run has remaps to ask for.
    pub(crate) fn has_remaps(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge && !self.remaps.is_empty()
    }

    /// On a merge, asks every `merge_remap` hook, checks the mapped-to rows exist at the receiving tenant, leaves the
    /// mapped rows (and the rows that follow them) out of the `resolved` tables, and keeps the maps in `context` for
    /// the copy to rewrite the references. Nothing on a split.
    pub(crate) async fn apply_remaps(
        &self,
        tables: &TenantTables,
        resolved: &mut [Resolved],
        context: &mut RelocationContext,
    ) -> Result<(), Error> {
        if !self.has_remaps(context.kind()) {
            return Ok(());
        }
        let source = context.source_tenant();
        let mut remaps = Remaps::default();
        for declaration in &self.remaps {
            // Module chưa có bảng ở database này (module tắt chỉ có ở một đầu…): không có gì để ánh xạ.
            if !tables.contains(declaration.table) {
                continue;
            }
            let mut map = IdMap::new();
            for (from, to) in declaration.hook.remap(context).await? {
                if map.insert(from, to).is_some_and(|before| before != to) {
                    return Err(Error::internal(format!(
                        "the merge remap of `{}` maps row {from} twice",
                        declaration.table
                    )));
                }
            }
            if map.is_empty() {
                continue;
            }
            let wanted: HashSet<Uuid> = map.values().copied().collect();
            // Một-một: hai dòng ánh xạ vào cùng một dòng thì tham chiếu viết lại có thể trùng unique ở đích (một thành
            // viên giữ cả hai role), lượt kẹt ở bước kiểm.
            if wanted.len() != map.len() {
                return Err(Error::internal(format!(
                    "the merge remap of `{}` maps two rows onto the same row; map one-to-one",
                    declaration.table
                )));
            }
            let found = tables
                .count_matching(
                    context.target(),
                    declaration.table,
                    tenant_is(context.target_tenant())
                        .add(Expr::col(Alias::new("id")).is_in(wanted.iter().copied())),
                )
                .await
                .map_err(|error| Error::internal(error.to_string()))?;
            if found != wanted.len() as u64 {
                return Err(missing(declaration.table, wanted.len() as u64 - found));
            }
            let keys: Vec<Uuid> = map.keys().copied().collect();
            let map = Arc::new(map);
            // Dòng được ánh xạ và các dòng đi theo nó (mọi tầng): không chép. Điều kiện "là dòng được ánh xạ" của
            // từng bảng, đi từ bảng gốc xuống bảng con.
            let mut mapped: Vec<(String, Condition)> = vec![(
                declaration.table.to_owned(),
                tenant_is(source).add(Expr::col(Alias::new("id")).is_in(keys)),
            )];
            let mut index = 0;
            while let Some((parent, condition)) = mapped.get(index).cloned() {
                index += 1;
                for (child, policy) in &self.tables {
                    let TablePolicy::FollowParent { parent_table, column, parent_column } = policy
                    else {
                        continue;
                    };
                    if *parent_table != parent || !tables.contains(child) {
                        continue;
                    }
                    // `IS NOT NULL`: dòng con không trỏ cha nào thì "không phải dòng được ánh xạ" (không để NULL làm cả
                    // điều kiện phủ định thành NULL và loại nhầm dòng đó).
                    let follows =
                        tenant_is(source).add(Expr::col(Alias::new(*column)).is_not_null()).add(
                            Expr::col(Alias::new(*column)).in_subquery(
                                Query::select()
                                    .column(Alias::new(*parent_column))
                                    .from(Alias::new(parent.as_str()))
                                    .cond_where(
                                        condition.clone().add(
                                            Expr::col(Alias::new(*parent_column)).is_not_null(),
                                        ),
                                    )
                                    .to_owned(),
                            ),
                        );
                    mapped.push(((*child).to_owned(), follows));
                }
            }
            for (table, condition) in mapped {
                if let Some(entry) = resolved.iter_mut().find(|entry| entry.table == table)
                    && let Treatment::Select { condition: chosen, .. } = &mut entry.treatment
                {
                    *chosen = chosen.clone().add(condition.not());
                }
            }
            let referenced = self.tables.iter().filter_map(|(by, policy)| match policy {
                TablePolicy::Referenced { by_table, by_column, column }
                    if *by == declaration.table && *column == "id" =>
                {
                    Some((*by_table, *by_column))
                }
                _ => None,
            });
            for (table, column) in declaration.references.iter().copied().chain(referenced) {
                // Chỉ bảng kernel tự chép (hay để lại: dòng ở lại của khách bị gộp bị dọn cùng khách) mới viết lại được.
                let copied =
                    resolved.iter().find(|entry| entry.table == table).is_none_or(|entry| {
                        matches!(entry.treatment, Treatment::Select { .. } | Treatment::Leave)
                    });
                if !copied {
                    return Err(Error::internal(format!(
                        "the merge remap of `{}` rewrites `{table}.{column}`, a table the kernel does not copy",
                        declaration.table
                    )));
                }
                remaps.columns.entry(table.to_owned()).or_default().push(Rewritten {
                    column: column.to_owned(),
                    points_to: declaration.table,
                    map: map.clone(),
                });
            }
            remaps.tables.insert(declaration.table.to_owned(), map);
        }
        context.set_remaps(remaps);
        Ok(())
    }
}
