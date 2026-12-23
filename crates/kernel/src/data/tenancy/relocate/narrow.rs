//! What a merge leaves out or changes so that it never widens what the receiving tenant allows
//! ([`Narrowed`], answered by [`RelocationCheck::narrow`](super::RelocationCheck::narrow)).

use std::collections::HashSet;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, Value};
use uuid::Uuid;

use super::policy::{Policies, Resolved, Treatment};
use super::remap::Remaps;
use super::{RelocationContext, RelocationKind, RelocationWarning, TablePolicy};
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::transfer::{Row, TenantTables, tenant_is};

/// A value a merge writes instead of the merged tenant's ([`Narrowed::write`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NarrowedValue {
    Bool(bool),
    Text(&'static str),
    Uuid(Uuid),
    /// No value, in a nullable column.
    Null,
}

impl NarrowedValue {
    /// The value to write; `None`: NULL, whose type is the column's.
    fn value(&self) -> Option<Value> {
        match self {
            NarrowedValue::Bool(value) => Some(Value::Bool(Some(*value))),
            NarrowedValue::Text(value) => Some(Value::String(Some((*value).to_owned()))),
            NarrowedValue::Uuid(value) => Some(Value::Uuid(Some(*value))),
            NarrowedValue::Null => None,
        }
    }
}

/// What a module takes away from its own rows while a merge brings them
/// ([`RelocationCheck::narrow`](super::RelocationCheck::narrow)): rows that stay behind (deleted with the merged
/// tenant) and columns written with another value. Rows are named by IDs, any number of them.
///
/// ```
/// use autoxide_kernel::unstable::tenancy::{Narrowed, NarrowedValue};
/// # let (branch, admins, endpoints) = (uuid::Uuid::nil(), vec![], vec![]);
/// Narrowed::new()
///     // Rows of `shop_members` whose `role_id` is one of `admins` do not come.
///     .leave_out("shop_members", "role_id", admins)
///     // What watched the whole merged tenant watches its branch only.
///     .write("shop_hooks", "org_id", NarrowedValue::Uuid(branch), endpoints)
///     .warn("shop_hooks", "shop.merge_hooks_narrowed", "2 hooks now watch their branch only.");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Narrowed {
    left_out: Vec<(&'static str, &'static str, Vec<Uuid>)>,
    written: Vec<(&'static str, &'static str, NarrowedValue, Vec<Uuid>)>,
    warnings: Vec<RelocationWarning>,
}

impl Narrowed {
    pub fn new() -> Self {
        Self::default()
    }

    /// The rows of `table` whose UUID column `column` is one of `ids` do not come, nor do the rows that follow them
    /// (`Relocation::follow`, at any depth). Nothing to say for a table whose rows do not come anyway. Not a table the
    /// law retains (`Manifest::retained_tables`), nor one followed by such a table.
    #[must_use]
    pub fn leave_out(
        mut self,
        table: &'static str,
        column: &'static str,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Self {
        let ids: Vec<Uuid> = ids.into_iter().collect();
        if !ids.is_empty() {
            self.left_out.push((table, column, ids));
        }
        self
    }

    /// The rows of `table` whose `id` is one of `ids` come with `value` in `column`. Not a sealed column. The plan compares
    /// unique keys as the merged tenant holds them: a value written into a unique key must not collide.
    #[must_use]
    pub fn write(
        mut self,
        table: &'static str,
        column: &'static str,
        value: NarrowedValue,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Self {
        let ids: Vec<Uuid> = ids.into_iter().collect();
        if !ids.is_empty() {
            self.written.push((table, column, value, ids));
        }
        self
    }

    /// Tells the operator in the plan (a warning about `table`): what does not come, and what to do about it.
    #[must_use]
    pub fn warn(
        mut self,
        table: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        self.warnings.push(RelocationWarning::new(table, code, message));
        self
    }
}

/// Columns of one table a merge writes with another value.
#[derive(Debug, Clone)]
pub(crate) struct Written {
    column: &'static str,
    value: Option<Value>,
    ids: HashSet<Uuid>,
}

/// Writes the narrowed values into `row` of a table.
pub(super) fn write_into(row: &mut Row, written: &[Written]) {
    if written.is_empty() {
        return;
    }
    let Some(id) = row.uuid("id") else { return };
    for change in written.iter().filter(|change| change.ids.contains(&id)) {
        // Postgres đòi NULL đúng kiểu cột: lấy kiểu từ giá trị đang có của dòng.
        let value = change.value.clone().or_else(|| row.get(change.column).map(Value::as_null));
        if let Some(value) = value {
            row.set(change.column, value);
        }
    }
}

/// The rows of `table` that satisfy `condition` and the rows that follow them, at any depth, table by table.
pub(super) fn with_followers(
    policies: &Policies,
    tables: &TenantTables,
    source: TenantId,
    table: &str,
    condition: Condition,
) -> Vec<(String, Condition)> {
    let mut chosen: Vec<(String, Condition)> = vec![(table.to_owned(), condition)];
    let mut index = 0;
    while let Some((parent, condition)) = chosen.get(index).cloned() {
        index += 1;
        for (child, policy) in &policies.tables {
            let (TablePolicy::FollowParent { parent_table, column, parent_column }
            | TablePolicy::FollowLeaving { parent_table, column, parent_column }) = policy
            else {
                continue;
            };
            if *parent_table != parent || !tables.contains(child) {
                continue;
            }
            // `IS NOT NULL`: dòng con không trỏ cha nào thì "không phải dòng được chọn" (không để NULL làm cả điều kiện
            // phủ định thành NULL và loại nhầm dòng đó).
            let follows = tenant_is(source).add(Expr::col(Alias::new(*column)).is_not_null()).add(
                Expr::col(Alias::new(*column)).in_subquery(
                    Query::select()
                        .column(Alias::new(*parent_column))
                        .from(Alias::new(parent.as_str()))
                        .cond_where(
                            condition
                                .clone()
                                .add(Expr::col(Alias::new(*parent_column)).is_not_null()),
                        )
                        .to_owned(),
                ),
            );
            chosen.push(((*child).to_owned(), follows));
        }
    }
    chosen
}

/// Takes the rows `chosen` (by table) out of what the kernel copies, and remembers them in `remaps`: the clean step
/// deletes them at the merged tenant.
pub(super) fn leave_out(
    resolved: &mut [Resolved],
    remaps: &mut Remaps,
    chosen: Vec<(String, Condition)>,
) {
    for (table, condition) in chosen {
        if let Some(entry) = resolved.iter_mut().find(|entry| entry.table == table)
            && let Treatment::Select { condition: kept, .. } = &mut entry.treatment
        {
            *kept = kept.clone().add(condition.clone().not());
        }
        // Bảng nằm dưới hai khai báo: dòng bỏ là hợp của các điều kiện.
        let dropped = remaps.dropped.entry(table).or_insert_with(Condition::any);
        *dropped = dropped.clone().add(condition);
    }
}

impl Policies {
    /// On a merge, asks every module what it takes away from its rows ([`Narrowed`]) and applies it to the `resolved`
    /// tables and to `context`; returns the warnings for the plan. The plan, the freeze step's last check and the copy
    /// each ask: both tenants take no writes between the last two, so they get the same answer. `retained`: tables
    /// retained by law, whose rows are never left out. An error before anything is copied ends the run: the tenants
    /// never wait frozen for a module to be fixed.
    pub(crate) async fn apply_narrowing(
        &self,
        tables: &TenantTables,
        resolved: &mut [Resolved],
        context: &mut RelocationContext,
        retained: &[&'static str],
    ) -> Result<Vec<RelocationWarning>, Error> {
        if context.kind() != RelocationKind::Merge {
            return Ok(Vec::new());
        }
        let mut remaps = context.remaps().clone();
        let mut warnings = Vec::new();
        let backend = sea_orm::ConnectionTrait::get_database_backend(context.source().write());
        for check in self.checks().iter().filter(|check| check.applies(context.kind())) {
            let narrowed = check.narrow(context).await?;
            warnings.extend(narrowed.warnings);
            for (table, column, ids) in narrowed.left_out {
                if !self.narrows(tables, resolved, table, column)? {
                    continue;
                }
                if !tables.is_uuid_column(table, column) {
                    return Err(misused(table, column, "is not a UUID column"));
                }
                // Danh sách dài tuỳ ý (tài khoản của cả nhánh): một tham số, không vượt trần tham số của database.
                // `IS NOT NULL`: phủ định của `NULL IN (…)` là NULL, dòng có cột trống sẽ không sang mà không ai biết.
                let rows = tenant_is(context.source_tenant())
                    .add(Expr::col(Alias::new(column)).is_not_null())
                    .add(crate::db::uuids_in(backend, column, &ids));
                let chosen = with_followers(self, tables, context.source_tenant(), table, rows);
                // Bước dọn xoá dòng đã chọn của bảng luật bắt giữ, không biết dòng nào bị bỏ lại: mất dòng phải giữ.
                if let Some((kept, _)) =
                    chosen.iter().find(|(table, _)| retained.contains(&table.as_str()))
                {
                    return Err(misused(kept, column, "belongs to rows retained by law"));
                }
                leave_out(resolved, &mut remaps, chosen);
            }
            for (table, column, value, ids) in narrowed.written {
                if !self.narrows(tables, resolved, table, column)? {
                    continue;
                }
                if !tables.is_uuid_column(table, "id") {
                    return Err(misused(table, "id", "is not a UUID column"));
                }
                if self
                    .sealed(table)
                    .iter()
                    .any(|sealed| sealed.column == column || sealed.row_column == column)
                {
                    return Err(misused(table, column, "is sealed or identifies a sealed column"));
                }
                remaps.written.entry(table.to_owned()).or_default().push(Written {
                    column,
                    value: value.value(),
                    ids: ids.into_iter().collect(),
                });
            }
        }
        context.set_remaps(remaps);
        Ok(warnings)
    }

    /// Whether the kernel copies rows of `table`; an error when it has no column `column`, or a module copies it.
    fn narrows(
        &self,
        tables: &TenantTables,
        resolved: &[Resolved],
        table: &str,
        column: &str,
    ) -> Result<bool, Error> {
        // Tên bảng gõ sai không được thành "không có gì để thu hẹp".
        if !self.tables.contains_key(table) {
            return Err(misused(table, column, "belongs to a table no module declares"));
        }
        // Module tắt chỉ có bảng ở một đầu: kế hoạch chưa đọc bảng đó, lượt chạy thật dựng bảng rồi hỏi lại.
        let Some(entry) = resolved.iter().find(|entry| entry.table == table) else {
            return Ok(false);
        };
        if !tables.has_column(table, column) {
            return Err(misused(table, column, "does not exist"));
        }
        match entry.treatment {
            Treatment::Select { .. } => Ok(true),
            Treatment::Leave | Treatment::Drop => Ok(false),
            _ => Err(misused(table, column, "belongs to a table the kernel does not copy itself")),
        }
    }
}

// Lỗi lập trình của module: dừng lượt, không bao giờ chép rộng hơn điều module muốn.
fn misused(table: &str, column: &str, why: &str) -> Error {
    Error::internal(format!("a merge cannot narrow `{table}`: column `{column}` {why}"))
}
