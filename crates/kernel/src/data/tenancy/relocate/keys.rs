//! The keys of the rows a run brings, compared with those of the target: rows both tenants have, unique values and primary
//! keys taken there, rows of a split that would share a value once put at the root of the new tenant.

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::policy::Resolved;
use super::{RelocationConflict, RelocationContext};
use crate::error::Error;
use crate::transfer::{TenantTables, TransferError, primary_key, tenant_is, unique_indexes};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// The tenant column: not compared in keys (changing the tenant is intentional).
pub(super) const TENANT: &str = "tenant_id";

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

pub(super) fn join(values: &[Option<String>]) -> String {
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
pub(super) struct Keys {
    /// Columns of the primary key, without `tenant_id`.
    pub(super) pk: Vec<String>,
    /// Primary key (without `tenant_id`) of the row going.
    moving: HashSet<Vec<Option<String>>>,
    /// Primary key of the row already at the target.
    existing: HashSet<Vec<Option<String>>>,
    /// Per unique index: (columns, value → primary key at the source, value → primary key at the target).
    unique: Vec<UniqueKeys>,
    /// Primary keys of rows going that another tenant holds at the target database.
    taken: Vec<Vec<Option<String>>>,
    /// The primary key is `tenant_id` alone.
    pub(super) keyed_by_tenant_only: bool,
    /// Split: per unique index, rows going that would hold one value twice once those from above the branch belong to its
    /// root unit.
    doubled: Vec<(Vec<String>, Vec<String>)>,
}

impl Keys {
    pub(super) async fn read(
        tables: &TenantTables,
        table: &Resolved,
        condition: &Condition,
        context: &RelocationContext,
    ) -> Result<Self, Error> {
        let name = table.table.as_str();
        let (source, target) = (context.source(), context.target());
        let full_pk = primary_key(source.write(), name).await.map_err(transfer)?;
        let keyed_by_tenant = full_pk.iter().any(|column| column == TENANT);
        let pk: Vec<String> = full_pk.into_iter().filter(|column| column != TENANT).collect();
        let target_rows = tenant_is(context.target_tenant());
        // Lượt gộp có `merge_remap`: khoá của dòng nguồn so với đích theo giá trị bước chép sẽ ghi (cột viết lại trỏ
        // dòng của khách nhận) — giá trị viết lại trùng unique / khoá chính ở đích phải lộ ở kế hoạch, không để bước
        // chép bỏ dòng im lặng rồi bước kiểm lệch mãi.
        let rewrite = |columns: &[String], mut rows: Vec<Vec<Option<String>>>| {
            for row in &mut rows {
                table.rewrite_key(context, columns, row);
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
        let (mut unique, mut doubled) = (Vec::new(), Vec::new());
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
                if table.rehomed.is_some() {
                    let twice = held_twice(&from);
                    if !twice.is_empty() {
                        doubled.push((columns.clone(), twice));
                    }
                }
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
        Ok(Keys { pk, moving, existing, unique, taken, keyed_by_tenant_only, doubled })
    }

    /// Rows going whose primary key already exists at the target.
    pub(super) fn existing(&self) -> u64 {
        self.moving.intersection(&self.existing).count() as u64
    }

    /// Rows going that cannot be written at the target: a unique value or (`taken`) a primary key held there.
    pub(super) fn blocking(&self, name: &str) -> Vec<RelocationConflict> {
        let mut found = self.unique_conflicts(name);
        for (columns, rows) in &self.doubled {
            found.push(RelocationConflict::new(
                name,
                "unique",
                format!(
                    "Rows of `{name}` held above the branch come to the root unit of the new tenant, where several rows \
                     would then hold the same `{}`; rename or delete all but one first.",
                    columns.join(", ")
                ),
                rows.clone(),
            ));
        }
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
    pub(super) fn both_have_the_row(&self, name: &str) -> Option<RelocationConflict> {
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

/// The keys, with the value, of the rows of `from` whose unique value another row of `from` has too.
fn held_twice(from: &[(Vec<String>, Vec<Option<String>>)]) -> Vec<String> {
    let mut holders: HashMap<&Vec<String>, usize> = HashMap::new();
    for (value, _) in from {
        *holders.entry(value).or_default() += 1;
    }
    let mut twice: Vec<String> = from
        .iter()
        .filter(|(value, _)| holders[value] > 1)
        .map(|(value, key)| format!("{} ({})", join(key), value.join(",")))
        .collect();
    twice.sort();
    twice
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
