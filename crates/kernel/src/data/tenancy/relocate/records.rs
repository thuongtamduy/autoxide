//! Split: rows that name a record of any module in one column (`<module>.<kind>:<id>`, or its UUID): which of those
//! records travel is known only once the tables of every module are resolved, so the run is resolved in rounds.

use std::collections::{BTreeSet, HashMap, HashSet};

use sea_orm::sea_query::Condition;
use uuid::Uuid;

use super::policy::{Policies, Resolved, Treatment};
use super::resolver::Asked;
use super::{RelocationKind, TablePolicy};
use crate::error::Error;
use crate::transfer::{TenantTables, TransferError, tenant_is};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// Split: the IDs of what travels, the units of the branch included. Empty on a merge, where everything travels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Travel {
    /// At the new tenant after the run, moved or copied.
    pub(crate) moved: HashSet<Uuid>,
    /// Those the source tenant keeps no row of.
    pub(crate) leaving: HashSet<Uuid>,
    /// The units of the branch.
    pub(crate) units: HashSet<Uuid>,
    /// Those copied because records of both sides use them (`held_by`, `shared_from_above`): their history is about records
    /// of other branches too.
    pub(crate) shared: HashSet<Uuid>,
}

/// The values of the naming column of one table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Named {
    /// Naming a record that travels.
    pub(super) going: BTreeSet<String>,
    /// Naming a record the source keeps no row of.
    pub(super) leaving: BTreeSet<String>,
    /// Naming no UUID: nobody can tell whether the record travels; the rows stay.
    pub(super) unknown: BTreeSet<String>,
}

/// By table declared with [`TablePolicy::ByRecord`], what its rows name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct NamedRecords(HashMap<&'static str, Named>);

impl NamedRecords {
    pub(super) fn of(&self, table: &str) -> Option<&Named> {
        self.0.get(table)
    }

    /// The tables with rows whose record cannot be told, with how many different records they name.
    pub(super) fn unknown(&self) -> impl Iterator<Item = (&'static str, usize)> {
        let named = self.0.iter().filter(|(_, named)| !named.unknown.is_empty());
        named.map(|(table, named)| (*table, named.unknown.len()))
    }
}

/// The UUID a record key ends with: `<module>.<kind>:<uuid>`, or the UUID alone.
pub(super) fn record_id(value: &str) -> Option<Uuid> {
    value.rsplit(':').next()?.parse().ok()
}

/// The condition "`column` is one of `values`", as one parameter whatever their number. `uuid`: the column is a UUID.
pub(super) fn listed(
    backend: sea_orm::DbBackend,
    column: &str,
    uuid: bool,
    values: &BTreeSet<String>,
) -> Condition {
    if uuid {
        let ids: Vec<Uuid> = values.iter().filter_map(|value| value.parse().ok()).collect();
        crate::db::uuids_in(backend, column, &ids)
    } else {
        crate::db::texts_in(backend, column, values.iter().cloned())
    }
}

/// A run's tables with what each does.
pub(super) struct Resolution {
    pub(super) resolved: Vec<Resolved>,
    pub(super) travel: Travel,
    pub(super) named: NamedRecords,
}

impl Policies {
    /// Resolves the installed tables. Split: `branch` holds the units of the branch, `known` what travels in tables read
    /// apart from these ones (a turned-off module's, in a dry run).
    pub(super) async fn resolve_all(
        &self,
        tables: &TenantTables,
        asked: Asked<'_>,
        branch: &[Uuid],
        known: Option<&Travel>,
    ) -> Result<Resolution, Error> {
        let mut resolved = self.resolve(tables, asked).await?;
        let mut named = NamedRecords::default();
        if asked.kind == RelocationKind::Merge {
            return Ok(Resolution { resolved, travel: Travel::default(), named });
        }
        let mut base = known.cloned().unwrap_or_default();
        base.moved.extend(branch);
        base.leaving.extend(branch);
        base.units.extend(branch);
        let every: HashSet<String> = resolved.iter().map(|table| table.table.clone()).collect();
        // Bảng nêu bản ghi (và bảng dựa vào nó) lúc này còn "ở lại": không góp ID nào. Bảng dùng chung đã góp một phần, dòng
        // vừa đi thêm có thể kéo thêm dòng của nó: đọc lại mỗi vòng, cùng các bảng đi theo.
        let waiting: HashSet<String> = resolved
            .iter()
            .filter(|table| {
                matches!(table.treatment, Treatment::Leave)
                    || matches!(
                        self.tables.get(table.table.as_str()),
                        Some(
                            TablePolicy::SharedFromAbove { .. }
                                | TablePolicy::HeldBy { .. }
                                | TablePolicy::FollowParent { .. }
                                | TablePolicy::FollowLeaving { .. }
                                | TablePolicy::Referenced { .. }
                        )
                    )
            })
            .map(|table| table.table.clone())
            .collect();
        self.add_ids(tables, &resolved, &every, asked, &mut base).await?;
        let naming: Vec<(&'static str, &'static str)> = self
            .tables
            .iter()
            .filter_map(|(table, policy)| match policy {
                TablePolicy::ByRecord { column } if tables.contains(table) => {
                    Some((*table, *column))
                }
                _ => None,
            })
            .collect();
        let mut travel = base.clone();
        if naming.is_empty() {
            return Ok(Resolution { resolved, travel, named });
        }
        let mut values: Vec<(&'static str, BTreeSet<String>)> = Vec::new();
        for (table, column) in naming {
            let rows = tables
                .values(
                    asked.database.fresh_connection(),
                    table,
                    &[column.to_owned()],
                    tenant_is(asked.source),
                )
                .await
                .map_err(transfer)?;
            values.push((table, rows.into_iter().filter_map(|mut row| row.pop()?).collect()));
        }
        // Một bản ghi được nêu có thể nằm ở chính bảng dựa vào bảng nêu (bình luận về một file): lặp tới khi không thêm gì.
        // Tập chỉ lớn lên nên vòng lặp dừng.
        loop {
            let next = NamedRecords(
                values.iter().map(|(table, values)| (*table, name(values, &travel))).collect(),
            );
            if next == named {
                return Ok(Resolution { resolved, travel, named });
            }
            named = next;
            resolved = self.resolve(tables, Asked { named: &named, ..asked }).await?;
            travel = base.clone();
            self.add_ids(tables, &resolved, &waiting, asked, &mut travel).await?;
        }
    }

    /// Whether the rows of `table` that are copied are so because both sides use them, or the row they follow.
    fn shares(&self, table: &str) -> bool {
        let mut table = table;
        // Khai báo vòng tròn đã bị từ chối lúc dựng cách xử lý từng bảng, trước khi tới đây.
        while let Some(TablePolicy::FollowParent { parent_table, .. }) = self.tables.get(table) {
            table = parent_table;
        }
        matches!(
            self.tables.get(table),
            Some(TablePolicy::SharedFromAbove { .. } | TablePolicy::HeldBy { .. })
        )
    }

    /// Adds the primary keys of the rows that travel in the tables of `only` (those with a UUID `id` column) to `travel`.
    async fn add_ids(
        &self,
        tables: &TenantTables,
        resolved: &[Resolved],
        only: &HashSet<String>,
        asked: Asked<'_>,
        travel: &mut Travel,
    ) -> Result<(), Error> {
        let read = async |table: &str, condition: &Condition| {
            let connection = asked.database.fresh_connection();
            let rows = tables
                .values(connection, table, &["id".to_owned()], condition.clone())
                .await
                .map_err(transfer)?;
            let ids = rows.into_iter().filter_map(|row| row[0].as_deref()?.parse::<Uuid>().ok());
            Ok::<_, Error>(ids.collect::<HashSet<_>>())
        };
        for table in resolved.iter().filter(|table| only.contains(&table.table)) {
            let Treatment::Select { condition, leaving, .. } = &table.treatment else { continue };
            if !tables.is_uuid_column(&table.table, "id") {
                continue;
            }
            let ids = read(&table.table, condition).await?;
            let gone = match (table.treatment.leaving(), leaving) {
                (Some(_), None) => ids.clone(),
                (Some(gone), Some(_)) => read(&table.table, gone).await?,
                (None, _) => HashSet::new(),
            };
            if self.shares(&table.table) {
                travel.shared.extend(ids.difference(&gone));
            }
            travel.leaving.extend(gone);
            travel.moved.extend(ids);
        }
        Ok(())
    }
}

fn name(values: &BTreeSet<String>, travel: &Travel) -> Named {
    let mut named = Named::default();
    for value in values {
        match record_id(value) {
            None => {
                named.unknown.insert(value.clone());
            }
            Some(id) => {
                if travel.moved.contains(&id) {
                    named.going.insert(value.clone());
                }
                if travel.leaving.contains(&id) {
                    named.leaving.insert(value.clone());
                }
            }
        }
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_trong_khoa_ban_ghi() {
        let id = Uuid::now_v7();
        assert_eq!(record_id(&format!("blog.post:{id}")), Some(id));
        assert_eq!(record_id(&id.to_string()), Some(id));
        assert_eq!(record_id("blog.page:home"), None);
        assert_eq!(record_id(""), None);
    }
}
