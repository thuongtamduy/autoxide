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
/// When it is asked: when the plan is built and at the end of the freeze step, once both tenants stopped taking
/// writes. The run keeps that last answer: the copy and verify steps use it without asking again, so every step works
/// with the same map. Read both tenants through [`RelocationContext::source_snapshot`] and
/// [`RelocationContext::target_snapshot`]; change nothing.
///
/// The answer:
/// - one pair per mapped row: the key is a row of the merged tenant (`context.source_tenant()`), the value a live row
///   (not in the trash) of the receiving tenant (`context.target_tenant()`), both by column `id`. The value must not be
///   a row the merged tenant also holds by that ID and keeps (after a split, renamed there): references rewritten onto
///   it would collide with that row's own;
/// - one-to-one: two rows mapped onto the same row are refused, as rewritten references could then collide on a unique
///   index (one membership holding both roles). Map one of them and let the other move as it is;
/// - after a split and a merge back, rows shared by ID are already the same row: leave them out (a pair mapping a row
///   onto itself is ignored, so its new children at the merged tenant still go; it still counts for one-to-one);
/// - at most 1000 pairs (built-in rows); an empty list maps nothing.
///
/// What the kernel does with it, on a merge only:
/// - a mapped row is not copied: the receiving tenant keeps its own row as it is;
/// - the rows that follow it ([`TablePolicy::FollowParent`], at any depth) are not copied either. They are dropped, not
///   merged: the receiving row's own children win. The merged role's extra permissions are lost, and its members get
///   the permissions of the receiving tenant's row;
/// - the table must be one the kernel copies (not `custom` / `handled_by`) and not retained by law
///   (`Manifest::retained_tables`): the clean step deletes the mapped rows at the merged tenant;
/// - every declared reference to the table is rewritten to the receiving tenant's row while copying: the `references`
///   of `merge_remap`, and the `by_table.by_column` of a [`TablePolicy::Referenced`] on it (a table referenced by
///   another column than `id` cannot be remapped). A column is rewritten for one remapped table only, and not when it
///   identifies the rows of a [`SealedColumn`](super::SealedColumn). Only UUID columns of tables
///   the kernel copies can be rewritten: a reference in a `custom` / `handled_by` / `must_be_empty` table is refused,
///   and so is the column a [`TablePolicy::FollowParent`] table follows its parent by (such rows are dropped with the
///   mapped row). References held by OTHER modules (they keep IDs without a foreign key) are not rewritten and are left
///   pointing to a row the merge removes: such a module must not keep IDs of a remapped table;
/// - the plan reports neither a `unique` conflict for a mapped row nor a `reference` conflict for a rewritten
///   reference, and warns `relocation_merge_remap` with how many rows map. Keys are compared with the receiving
///   tenant as rewritten: a rewritten reference that collides on a unique index there (both tenants hold a rule for
///   their `admin` role) is a `unique` conflict of the plan.
///
/// Refusals: a mapped-to row the receiving tenant does not have (`tenancy.relocation_remap_missing`), an answer or a
/// declaration that breaks this contract (`tenancy.relocation_remap_invalid`). The plan lists them as blocking and the
/// run does not start; at the end of the freeze step they stop the run and both tenants are served again (so does a
/// conflict the receiving tenant created after the plan: the freeze step checks conflicts again). An error of the hook
/// itself (database…) is an error of the step, which runs again. The stored answer is not checked against the data
/// again; changing the module's relocation declarations while a run is between the freeze step and the switch is not
/// supported.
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
    /// By table, the rows left out (mapped rows and the rows that follow them): the clean step still deletes them at
    /// the merged tenant, so the plan counts them as leaving when it looks for rows staying whose parent leaves.
    pub(crate) dropped: HashMap<String, Condition>,
}

impl Remaps {
    /// Columns of `table` to rewrite.
    pub(crate) fn columns(&self, table: &str) -> &[Rewritten] {
        self.columns.get(table).map_or(&[], Vec::as_slice)
    }

    /// The maps, to store at the end of the freeze step ([`StoredRemaps`]).
    pub(crate) fn answers(&self) -> StoredRemaps {
        self.tables
            .iter()
            .map(|(table, map)| {
                let mut pairs: Vec<(Uuid, Uuid)> =
                    map.iter().map(|(from, to)| (*from, *to)).collect();
                pairs.sort_unstable();
                (table.clone(), pairs)
            })
            .collect()
    }

    /// `values` (of `columns` of a row of `table` at the merged tenant, as text: `transfer::canonical`) as the copy
    /// writes them: a rewritten column holds the receiving tenant's row. The plan and the verify step compare keys
    /// with the receiving tenant after this, so a rewritten value that collides is seen before copying.
    pub(crate) fn rewrite_values(
        &self,
        table: &str,
        columns: &[String],
        values: &mut [Option<String>],
    ) {
        for rewritten in self.columns(table) {
            for (column, value) in columns.iter().zip(values.iter_mut()) {
                if *column != rewritten.column {
                    continue;
                }
                let to = value
                    .as_deref()
                    .and_then(|text| Uuid::parse_str(text).ok())
                    .and_then(|from| rewritten.map.get(&from));
                if let Some(to) = to {
                    *value = Some(to.to_string());
                }
            }
        }
    }
}

/// Most pairs one hook may answer: the maps go into `IN (…)` lists, bound one parameter per ID (SQLite allows
/// 32 766). Built-in rows are a handful.
pub(crate) const MAX_PAIRS: usize = 1000;

/// Error when a module's `merge_remap` breaks the contract (two rows onto one, a column that is not a UUID…).
pub(crate) fn invalid(table: &str, problem: impl ToString) -> Error {
    Error::conflict(
        "tenancy.relocation_remap_invalid",
        "The merge remap of `{table}` cannot be used: {problem}. Fix the module's mapping.",
    )
    .with_param("table", table)
    .with_param("problem", problem)
}

/// Whether `error` is a refusal of the run by a merge remap (rather than a failure to ask: database…).
pub(crate) fn is_refusal(error: &Error) -> bool {
    ["tenancy.relocation_remap_missing", "tenancy.relocation_remap_invalid"].contains(&error.code())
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

/// The answers of the hooks at the end of the freeze step, by remapped table (`Options::remaps`).
pub(crate) type StoredRemaps = std::collections::BTreeMap<String, Vec<(Uuid, Uuid)>>;

/// The map of one answer, checked against the contract: at most [`MAX_PAIRS`] pairs, one-to-one (a pair mapping a
/// row onto itself counts too: `R → R` with `A → R` is two rows onto `R`); pairs mapping a row onto itself are left
/// out.
fn checked_map(table: &str, pairs: Vec<(Uuid, Uuid)>) -> Result<IdMap, Error> {
    if pairs.len() > MAX_PAIRS {
        return Err(invalid(table, format!("it maps {} rows, more than {MAX_PAIRS}", pairs.len())));
    }
    let mut all = IdMap::new();
    for (from, to) in pairs {
        if all.insert(from, to).is_some_and(|before| before != to) {
            return Err(invalid(table, format!("row {from} is mapped onto two rows")));
        }
    }
    let targets: HashSet<Uuid> = all.values().copied().collect();
    // Một-một: hai dòng ánh xạ vào cùng một dòng thì tham chiếu viết lại có thể trùng unique ở đích (một thành viên giữ
    // cả hai role), lượt kẹt ở bước kiểm.
    if targets.len() != all.len() {
        return Err(invalid(table, "two rows are mapped onto the same row; map one-to-one"));
    }
    // Dòng ánh xạ vào chính nó (tách rồi gộp lại: cùng một dòng): không có gì để ánh xạ. Giữ nó trong bản đồ thì dòng
    // đó và dòng con mới của nó ở khách bị gộp bị bỏ, trái với "không đổi gì".
    all.retain(|from, to| from != to);
    Ok(all)
}

/// Checks the rows of `map` in the databases: every key is a row of the merged tenant; every value a live row of the
/// receiving tenant, and not a row the merged tenant keeps (copies) itself — after a split and a merge back both
/// tenants hold the row by the same ID, and the rewritten references would then collide with that row's own.
async fn check_rows(
    tables: &TenantTables,
    table: &str,
    map: &IdMap,
    context: &RelocationContext,
) -> Result<(), Error> {
    let transfer = |error: crate::transfer::TransferError| Error::internal(error.to_string());
    // ID (khác nhau) của các dòng khớp `condition`: so tập, không so số dòng — `id` trùng trong khách không che dòng thiếu.
    let ids = |database: &crate::database::Database, condition: Condition| {
        let database = database.clone();
        async move {
            let rows = tables
                .values(database.write(), table, &["id".to_owned()], condition)
                .await
                .map_err(transfer)?;
            Ok::<HashSet<Option<String>>, Error>(
                rows.into_iter().filter_map(|row| row.into_iter().next()).collect(),
            )
        }
    };
    let id = || Expr::col(Alias::new("id"));
    let text = |ids: &mut dyn Iterator<Item = &Uuid>| -> HashSet<Option<String>> {
        ids.map(|id| Some(id.to_string())).collect()
    };
    let keys: Vec<Uuid> = map.keys().copied().collect();
    let wanted: Vec<Uuid> = map.values().copied().collect();
    let found = ids(
        context.source(),
        tenant_is(context.source_tenant()).add(id().is_in(keys.iter().copied())),
    )
    .await?;
    if found != text(&mut keys.iter()) {
        return Err(invalid(table, "it maps rows the merged tenant does not have"));
    }
    // Dòng đích: của khách nhận, còn sống (dòng trong thùng rác không phải "dòng khách nhận đang có").
    let mut exists = tenant_is(context.target_tenant()).add(id().is_in(wanted.iter().copied()));
    if tables.has_column(table, crate::db::trash::DELETED_AT) {
        exists = exists.add(Expr::col(Alias::new(crate::db::trash::DELETED_AT)).is_null());
    }
    let found = ids(context.target(), exists).await?;
    let lacking = text(&mut wanted.iter()).difference(&found).count();
    if lacking > 0 {
        return Err(missing(table, lacking as u64));
    }
    let kept = ids(
        context.source(),
        tenant_is(context.source_tenant())
            .add(id().is_in(wanted.iter().copied()))
            .add(id().is_not_in(keys.iter().copied())),
    )
    .await?
    .len();
    if kept > 0 {
        return Err(invalid(
            table,
            format!("{kept} rows are mapped onto rows the merged tenant also has and keeps"),
        ));
    }
    Ok(())
}

impl Policies {
    /// Columns the merge remaps would rewrite, checked once every module is collected: a column identifying the rows
    /// of a sealed column, or a column rewritten for two remapped tables (one through a `referenced` table).
    pub(super) fn remap_column_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut seen: HashMap<(&str, &str), &str> = HashMap::new();
        for remap in &self.remaps {
            let referenced = self.tables.iter().filter_map(|(by, policy)| match policy {
                TablePolicy::Referenced { by_table, by_column, column }
                    if *by == remap.table && *column == "id" =>
                {
                    Some((*by_table, *by_column))
                }
                _ => None,
            });
            let mut columns: Vec<(&str, &str)> = remap.references.clone();
            columns.extend(referenced);
            columns.sort_unstable();
            columns.dedup();
            for (table, column) in columns {
                if self
                    .sealed
                    .iter()
                    .any(|sealed| sealed.table == table && sealed.row_column == column)
                {
                    problems.push(format!(
                        "the merge remap of `{}` rewrites `{table}.{column}`, which identifies the rows of a \
                         sealed column",
                        remap.table
                    ));
                }
                if let Some(other) = seen.insert((table, column), remap.table)
                    && other != remap.table
                {
                    problems.push(format!(
                        "`{table}.{column}` is a reference of the merge remaps of both `{other}` and `{}`",
                        remap.table
                    ));
                }
            }
        }
        problems
    }

    /// Whether a merge run has remaps to ask for.
    pub(crate) fn has_remaps(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge && !self.remaps.is_empty()
    }

    /// On a merge, asks every `merge_remap` hook (or takes the answers `stored` at the end of the freeze step), checks
    /// the maps, leaves the mapped rows (and the rows that follow them) out of the `resolved` tables, and keeps the
    /// maps in `context` for the copy to rewrite the references. `retained`: tables retained by law, which cannot be
    /// remapped. Nothing on a split.
    pub(crate) async fn apply_remaps(
        &self,
        tables: &TenantTables,
        resolved: &mut [Resolved],
        context: &mut RelocationContext,
        stored: Option<&StoredRemaps>,
        retained: &[&'static str],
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
            // Bước chép / kiểm dùng câu trả lời đã lưu ở cuối bước đóng băng (cùng một bản đồ cho mọi bước, hook
            // không tất định cũng không làm lệch); kế hoạch và bước đóng băng hỏi hook.
            let pairs = match stored {
                Some(stored) => stored.get(declaration.table).cloned().unwrap_or_default(),
                None => declaration.hook.remap(context).await?,
            };
            if pairs.is_empty() {
                continue;
            }
            let map = checked_map(declaration.table, pairs)?;
            if map.is_empty() {
                continue;
            }
            // Chỉ bảng kernel tự chép mới bỏ được dòng được ánh xạ: bảng `custom` / `handled_by` do module chép, nó
            // vẫn chép dòng đó.
            let copied = resolved
                .iter()
                .find(|entry| entry.table == declaration.table)
                .is_some_and(|entry| matches!(entry.treatment, Treatment::Select { .. }));
            if !copied || !tables.is_uuid_column(declaration.table, "id") {
                return Err(invalid(
                    declaration.table,
                    "the table is not one the kernel copies by a UUID column `id`",
                ));
            }
            // Bản đồ đã lưu ở bước đóng băng đã qua lần kiểm này khi hai khách đã thôi nhận ghi: không kiểm lại (bị từ
            // chối ở bước chép thì bước chạy lại mãi, mà lần chép trước có thể đã ghi ở đích).
            if stored.is_none() {
                check_rows(tables, declaration.table, &map, context).await?;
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
            // Bước dọn xoá dòng được ánh xạ và dòng đi theo nó ở khách bị gộp mà không chép: bảng luật bắt giữ (bảng có
            // ánh xạ hay bảng con ở mọi tầng) thì mất dòng phải giữ.
            if let Some((table, _)) =
                mapped.iter().find(|(table, _)| retained.contains(&table.as_str()))
            {
                return Err(invalid(
                    declaration.table,
                    format!("`{table}`, whose mapped rows would be dropped, is retained by law"),
                ));
            }
            for (table, condition) in mapped {
                if let Some(entry) = resolved.iter_mut().find(|entry| entry.table == table)
                    && let Treatment::Select { condition: chosen, .. } = &mut entry.treatment
                {
                    *chosen = chosen.clone().add(condition.clone().not());
                }
                // Bảng nằm dưới hai khai báo (ánh xạ `x_roles` và `x_role_perms`): dòng bỏ là hợp của hai điều kiện.
                let dropped = remaps.dropped.entry(table).or_insert_with(Condition::any);
                *dropped = dropped.clone().add(condition);
            }
            // Bảng có ánh xạ là `referenced` theo cột khác `id`: tham chiếu theo cột đó không được viết lại.
            if let Some(TablePolicy::Referenced { column, .. }) = self.tables.get(declaration.table)
                && *column != "id"
            {
                return Err(invalid(
                    declaration.table,
                    format!("the table is referenced by column `{column}`, not `id`"),
                ));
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
                    return Err(invalid(
                        declaration.table,
                        format!("it rewrites `{table}.{column}`, a table the kernel does not copy"),
                    ));
                }
                // Cột gõ sai hay không phải UUID: không viết lại được, tham chiếu sẽ trỏ dòng bước dọn xoá.
                if tables.contains(table) && !tables.is_uuid_column(table, column) {
                    return Err(invalid(
                        declaration.table,
                        format!("`{table}.{column}` is not a UUID column"),
                    ));
                }
                // Cùng cột khai hai lần (`references` và bảng `referenced`): viết lại một lần, không nối A → R → S.
                // Cột được viết lại là cột khoá AAD của cột niêm phong: mở giá trị niêm phong sau khi viết lại thì sai AAD.
                if self
                    .sealed
                    .iter()
                    .any(|sealed| sealed.table == table && sealed.row_column == column)
                {
                    return Err(invalid(
                        declaration.table,
                        format!("`{table}.{column}` identifies the rows of a sealed column"),
                    ));
                }
                let columns = remaps.columns.entry(table.to_owned()).or_default();
                match columns.iter().find(|known| known.column == column) {
                    None => columns.push(Rewritten {
                        column: column.to_owned(),
                        points_to: declaration.table,
                        map: map.clone(),
                    }),
                    Some(known) if known.points_to == declaration.table => {}
                    // Cùng cột trỏ hai bảng có ánh xạ (một qua `referenced`): một bên sẽ không được viết lại.
                    Some(known) => {
                        return Err(invalid(
                            declaration.table,
                            format!(
                                "`{table}.{column}` is also rewritten for the merge remap of `{}`",
                                known.points_to
                            ),
                        ));
                    }
                }
            }
            remaps.tables.insert(declaration.table.to_owned(), map);
        }
        context.set_remaps(remaps);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenancy::relocate::Relocation;

    // Hook không ánh xạ gì: chỉ để khai báo.
    struct Nothing;

    #[async_trait::async_trait]
    impl MergeRemap for Nothing {
        async fn remap(&self, _context: &RelocationContext) -> Result<Vec<(Uuid, Uuid)>, Error> {
            Ok(Vec::new())
        }
    }

    fn problems(declared: Vec<(&'static str, Relocation)>) -> Vec<String> {
        Policies::collect(declared).err().unwrap_or_default()
    }

    // Khai báo ánh xạ mâu thuẫn bị từ chối lúc khởi động: cột `follow` vừa là tham chiếu viết lại, bảng của module
    // khác, hai ánh xạ cùng một bảng. Khai báo đúng thì qua.
    #[test]
    fn khai_bao_anh_xa_sai_bi_tu_choi() {
        let hook: Arc<dyn MergeRemap> = Arc::new(Nothing);
        let base = || {
            Relocation::new()
                .copy_on_split(&["x_roles"])
                .follow("x_user_roles", "role_id", "x_roles")
                .by_org(&["x_members"])
        };
        let ok = base().merge_remap("x_roles", &[("x_members", "role_id")], hook.clone());
        assert!(problems(vec![("x", ok)]).is_empty());

        let follows = base().merge_remap("x_roles", &[("x_user_roles", "role_id")], hook.clone());
        let found = problems(vec![("x", follows)]);
        assert!(found.iter().any(|problem| problem.contains("follows its parent")), "{found:?}");

        let foreign = base().merge_remap("x_roles", &[("y_members", "role_id")], hook.clone());
        let found = problems(vec![("x", foreign)]);
        assert!(found.iter().any(|problem| problem.contains("`y_members`")), "{found:?}");

        let twice = base().merge_remap("x_roles", &[], hook.clone()).merge_remap(
            "x_roles",
            &[("x_members", "role_id")],
            hook.clone(),
        );
        let found = problems(vec![("x", twice)]);
        assert!(found.iter().any(|problem| problem.contains("two merge remaps")), "{found:?}");

        let shared = base()
            .copy_on_split(&["x_badges"])
            .merge_remap("x_roles", &[("x_members", "role_id")], hook.clone())
            .merge_remap("x_badges", &[("x_members", "role_id")], hook.clone());
        let found = problems(vec![("x", shared)]);
        assert!(found.iter().any(|problem| problem.contains("merge remaps of both")), "{found:?}");

        // Cột của bảng `referenced` trên `x_badges` cũng là tham chiếu khai cho `x_roles`.
        let through_referenced = Relocation::new()
            .copy_on_split(&["x_roles"])
            .referenced("x_badges", "x_members", "badge_id")
            .by_org(&["x_members"])
            .merge_remap("x_roles", &[("x_members", "badge_id")], hook.clone())
            .merge_remap("x_badges", &[], hook.clone());
        let found = problems(vec![("x", through_referenced)]);
        assert!(found.iter().any(|problem| problem.contains("merge remaps of both")), "{found:?}");

        let sealed = base()
            .merge_remap("x_roles", &[("x_members", "role_id")], hook.clone())
            .sealed("x_members", "secret", "x.member_secret", "role_id");
        let found = problems(vec![("x", sealed)]);
        assert!(found.iter().any(|problem| problem.contains("sealed column")), "{found:?}");
    }

    // Giá trị khoá của dòng nguồn qua bản đồ: cột viết lại thành dòng của khách nhận, cột khác và giá trị không có
    // trong bản đồ giữ nguyên.
    #[test]
    fn viet_lai_gia_tri_khoa_theo_ban_do() {
        let (from, to, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let mut remaps = Remaps::default();
        remaps.columns.insert(
            "x_member_roles".to_owned(),
            vec![Rewritten {
                column: "role_id".to_owned(),
                points_to: "x_roles",
                map: Arc::new(IdMap::from([(from, to)])),
            }],
        );
        let columns = ["member_id".to_owned(), "role_id".to_owned()];
        let mut mapped = [Some(from.to_string()), Some(from.to_string())];
        remaps.rewrite_values("x_member_roles", &columns, &mut mapped);
        assert_eq!(mapped, [Some(from.to_string()), Some(to.to_string())]);
        let mut kept = [Some(from.to_string()), Some(other.to_string())];
        remaps.rewrite_values("x_member_roles", &columns, &mut kept);
        assert_eq!(kept, [Some(from.to_string()), Some(other.to_string())]);
        let mut empty = [None, None];
        remaps.rewrite_values("x_member_roles", &columns, &mut empty);
        assert_eq!(empty, [None, None]);
    }
}
