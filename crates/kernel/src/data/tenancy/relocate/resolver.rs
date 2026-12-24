//! From the policy of each table to the rows it concerns: the conditions of a table that follows, is held by or shared
//! with others are built from those of the tables they name. What cannot be a stable condition (a tree to climb, "the
//! last one that uses it") is looked up at the source and becomes a list of IDs, so that it still holds while the clean
//! step deletes the rows it came from.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::pin::Pin;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, SelectStatement};
use uuid::Uuid;

use super::policy::{Mode, Policies, Treatment};
use super::records::NamedRecords;
use super::{OnMerge, OnSplit, RelocationKind, TablePolicy};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};
use crate::transfer::{TenantTables, TransferError, tenant_is};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// What a run asks of the tables: which tenant leaves, from which database, and what is known about both sides.
#[derive(Clone, Copy)]
pub(super) struct Asked<'a> {
    pub(super) kind: RelocationKind,
    pub(super) source: TenantId,
    /// Split: the root of the branch.
    pub(super) org: OrgId,
    pub(super) database: &'a Database,
    /// Merge: the one-row-per-tenant tables where the receiving tenant has its own row.
    pub(super) occupied: &'a BTreeSet<String>,
    /// Split: what the rows of the tables that name records of any module name (`records.rs`).
    pub(super) named: &'a NamedRecords,
}

pub(super) struct Resolver<'a> {
    policies: &'a Policies,
    tables: &'a TenantTables,
    asked: Asked<'a>,
    /// By table of a merge, the rows not copied because the receiving tenant's row replaces them or their parent.
    pub(super) dropped: HashMap<String, Condition>,
    done: HashMap<String, Treatment>,
    visiting: HashSet<String>,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(policies: &'a Policies, tables: &'a TenantTables, asked: Asked<'a>) -> Self {
        Resolver {
            policies,
            tables,
            asked,
            dropped: HashMap::new(),
            done: HashMap::new(),
            visiting: HashSet::new(),
        }
    }

    /// Rows of the source tenant whose `column` is a node of the branch.
    fn in_branch(&self, column: &str) -> Condition {
        let nodes = self.closure("descendant_id", "ancestor_id");
        tenant_is(self.asked.source).add(Expr::col(Alias::new(column)).in_subquery(nodes))
    }

    /// Rows of the source tenant that a unit above the branch, or no unit (the whole tenant), holds.
    fn above_branch(&self, column: &str) -> Condition {
        let nodes = self
            .closure("ancestor_id", "descendant_id")
            .and_where(Expr::col(Alias::new("ancestor_id")).ne(self.asked.org.as_uuid()))
            .to_owned();
        let unit = Condition::any()
            .add(Expr::col(Alias::new(column)).is_null())
            .add(Expr::col(Alias::new(column)).in_subquery(nodes));
        tenant_is(self.asked.source).add(unit)
    }

    /// `wanted` of the pairs of the organization tree whose `known` end is the root of the branch.
    fn closure(&self, wanted: &str, known: &str) -> SelectStatement {
        Query::select()
            .column(Alias::new(wanted))
            .from(Alias::new("kernel_org_closure"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(self.asked.source.as_uuid()))
            .and_where(Expr::col(Alias::new(known)).eq(self.asked.org.as_uuid()))
            .to_owned()
    }

    /// The rows of the source tenant whose `column` is one of `ids`.
    fn listed(&self, column: &str, ids: &[Uuid]) -> Condition {
        let backend = self.asked.database.write().get_database_backend();
        tenant_is(self.asked.source).add(crate::db::uuids_in(backend, column, ids))
    }

    /// The UUIDs in `column` of the rows of `table` that satisfy `condition`, as last committed.
    async fn ids(
        &self,
        table: &str,
        column: &str,
        condition: Condition,
    ) -> Result<HashSet<Uuid>, Error> {
        let connection = self.asked.database.fresh_connection();
        let rows = self
            .tables
            .values(connection, table, &[column.to_owned()], condition)
            .await
            .map_err(transfer)?;
        Ok(rows.into_iter().filter_map(|row| row[0].as_deref()?.parse().ok()).collect())
    }

    /// Like [`treat`](Self::treat), once per table.
    //
    // `Pin<Box<dyn Future>>`: hàm `async` tự gọi lại chính nó (bảng theo bảng) thì kiểu của nó dài vô hạn; cấp phát trên
    // heap cắt vòng đó.
    pub(super) fn treatment<'s>(
        &'s mut self,
        table: &'s str,
    ) -> Pin<Box<dyn Future<Output = Result<Treatment, Error>> + Send + 's>> {
        Box::pin(async move {
            if let Some(found) = self.done.get(table) {
                return Ok(found.clone());
            }
            if !self.tables.contains(table) {
                return Err(Error::internal(format!(
                    "a relocation policy refers to table `{table}`, which is not a tenant-level table \
                     of the installed modules"
                )));
            }
            if !self.visiting.insert(table.to_owned()) {
                return Err(Error::internal(format!(
                    "the relocation policies of `{table}` refer to each other in a loop"
                )));
            }
            let treatment = self.treat(table).await?;
            self.visiting.remove(table);
            self.done.insert(table.to_owned(), treatment.clone());
            Ok(treatment)
        })
    }

    async fn treat(&mut self, table: &str) -> Result<Treatment, Error> {
        let (policy, _) = self.policies.policy(self.tables, table);
        let source = self.asked.source;
        let all = move || Treatment::moving(tenant_is(source));
        if self.asked.kind == RelocationKind::Merge {
            return Ok(match policy {
                TablePolicy::MustBeEmpty => Treatment::Drain,
                TablePolicy::HandledBy { .. } => Treatment::Handled,
                TablePolicy::Custom(handler) => Treatment::Custom(handler),
                TablePolicy::OnePerTenant { .. } if !self.asked.occupied.contains(table) => all(),
                TablePolicy::OnePerTenant { combine: Some(hook), .. } => Treatment::Combine(hook),
                TablePolicy::OnePerTenant { combine: None, .. } => {
                    self.dropped.insert(table.to_owned(), tenant_is(source));
                    Treatment::Drop
                }
                TablePolicy::TenantWide { on_merge: OnMerge::Skip, .. } => Treatment::Leave,
                TablePolicy::TenantWide { .. }
                | TablePolicy::ByOrg { .. }
                | TablePolicy::OrgTree { .. }
                | TablePolicy::SharedFromAbove { .. }
                | TablePolicy::ByRecord { .. }
                | TablePolicy::HeldBy { .. } => all(),
                TablePolicy::FollowParent { parent_table, column, parent_column }
                | TablePolicy::FollowLeaving { parent_table, column, parent_column } => {
                    self.follow_merged(table, (parent_table, parent_column), column).await?
                }
                TablePolicy::Referenced { by_table, .. } => {
                    match self.treatment(by_table).await? {
                        // Dòng được trỏ tới là dữ liệu riêng: bảng trỏ tới nó bị bỏ hay được gộp thì nó vẫn sang.
                        Treatment::Select { .. } | Treatment::Drop | Treatment::Combine(_) => all(),
                        Treatment::Leave => Treatment::Leave,
                        _ => return Err(not_plain(table, by_table)),
                    }
                }
            });
        }
        Ok(match policy {
            TablePolicy::MustBeEmpty => Treatment::Drain,
            TablePolicy::HandledBy { .. } => Treatment::Handled,
            TablePolicy::Custom(handler) => Treatment::Custom(handler),
            TablePolicy::TenantWide { on_split, .. }
            | TablePolicy::OnePerTenant { on_split, .. } => match on_split {
                OnSplit::Stay => Treatment::Leave,
                OnSplit::Copy => Treatment::copied(tenant_is(source)),
            },
            TablePolicy::ByOrg { column } | TablePolicy::OrgTree { id: column, .. } => {
                Treatment::moving(self.in_branch(column))
            }
            TablePolicy::SharedFromAbove { column, parent, used_by, all } => {
                let shared = self.shared(table, column, parent, &used_by, all).await?;
                self.partly(self.in_branch(column), Some(self.listed("id", &shared)))
            }
            TablePolicy::FollowParent { parent_table, column, parent_column } => {
                let follows =
                    |condition| follow(source, column, parent_table, parent_column, condition);
                match self.treatment(parent_table).await? {
                    // Cha có dòng chỉ được chép (khách nguồn giữ): con của dòng đó cũng chỉ được chép.
                    Treatment::Select { mode, condition, leaving } => Treatment::Select {
                        mode,
                        condition: follows(condition),
                        leaving: leaving.map(follows),
                    },
                    Treatment::Leave => Treatment::Leave,
                    _ => return Err(not_plain(table, parent_table)),
                }
            }
            TablePolicy::FollowLeaving { parent_table, column, parent_column } => {
                match self.treatment(parent_table).await? {
                    treatment @ Treatment::Select { .. } => match treatment.leaving() {
                        Some(gone) => Treatment::moving(follow(
                            source,
                            column,
                            parent_table,
                            parent_column,
                            gone.clone(),
                        )),
                        None => Treatment::Leave,
                    },
                    Treatment::Leave => Treatment::Leave,
                    _ => return Err(not_plain(table, parent_table)),
                }
            }
            TablePolicy::Referenced { by_table, by_column, column } => {
                match self.treatment(by_table).await? {
                    Treatment::Select { condition, .. } => {
                        Treatment::copied(follow(source, column, by_table, by_column, condition))
                    }
                    Treatment::Leave => Treatment::Leave,
                    _ => return Err(not_plain(table, by_table)),
                }
            }
            TablePolicy::HeldBy { by_table, by_column, lent } => {
                self.held(table, by_table, by_column, lent).await?
            }
            TablePolicy::ByRecord { column } => match self.asked.named.of(table) {
                Some(named) => {
                    let backend = self.asked.database.write().get_database_backend();
                    let uuid = self.tables.is_uuid_column(table, column);
                    let listed = |values: &BTreeSet<String>| {
                        tenant_is(source).add(super::records::listed(backend, column, uuid, values))
                    };
                    Treatment::Select {
                        mode: Mode::Move,
                        condition: listed(&named.going),
                        leaving: Some(listed(&named.leaving)),
                    }
                }
                // Chưa biết bản ghi nào đi (lượt dựng đầu), hay không dòng nào nêu bản ghi đi.
                None => Treatment::Leave,
            },
        })
    }

    /// Rows that go as `leaving`, and rows of `shared` that are copied while the source keeps them.
    fn partly(&self, leaving: Condition, shared: Option<Condition>) -> Treatment {
        match shared {
            None => Treatment::moving(leaving),
            Some(shared) => Treatment::Select {
                mode: Mode::Move,
                condition: Condition::any().add(leaving.clone()).add(shared),
                leaving: Some(leaving),
            },
        }
    }

    // Lượt gộp: dòng đi theo cha.
    async fn follow_merged(
        &mut self,
        table: &str,
        (parent_table, parent_column): (&'static str, &'static str),
        column: &str,
    ) -> Result<Treatment, Error> {
        let source = self.asked.source;
        Ok(match self.treatment(parent_table).await? {
            // Dòng cha bị bỏ (khách nhận giữ dòng của mình): dòng đi theo nó cũng bỏ, không mồ côi ở khách
            // nhận; dòng không trỏ cha nào (hay trỏ cha khác) vẫn sang.
            Treatment::Select { .. } | Treatment::Drop
                if self.dropped.contains_key(parent_table) =>
            {
                let gone = self.dropped[parent_table].clone();
                let named = Expr::col(Alias::new(parent_column)).is_not_null();
                let follows = follow(source, column, parent_table, parent_column, gone.add(named))
                    .add(Expr::col(Alias::new(column)).is_not_null());
                self.dropped.insert(table.to_owned(), follows.clone());
                Treatment::moving(tenant_is(source).add(follows.not()))
            }
            // Dòng cha được module gộp vào dòng của khách nhận: dòng con sang theo, module trỏ chúng lại.
            Treatment::Select { .. } | Treatment::Combine(_) => {
                Treatment::moving(tenant_is(source))
            }
            Treatment::Leave => Treatment::Leave,
            _ => return Err(not_plain(table, parent_table)),
        })
    }

    /// Split: the rows of `table` that a row of `by_table` which travels points to; those no staying row points to
    /// leave the source, the others are copied. A travelling row that only borrows (`lent`) takes nothing away.
    async fn held(
        &mut self,
        table: &str,
        by_table: &str,
        by_column: &str,
        lent: Option<&str>,
    ) -> Result<Treatment, Error> {
        let holders = self.treatment(by_table).await?;
        let Treatment::Select { condition, .. } = &holders else {
            return match holders {
                Treatment::Leave => Ok(Treatment::Leave),
                _ => Err(not_plain(table, by_table)),
            };
        };
        let going = self.ids(by_table, by_column, condition.clone()).await?;
        // Dòng giữ còn ở nguồn sau bước dọn: mọi dòng trừ dòng rời đi, so theo khoá chính.
        let mut key =
            crate::transfer::primary_key(self.asked.database.fresh_connection(), by_table)
                .await
                .map_err(transfer)?;
        key.push(by_column.to_owned());
        let rows = |condition: Condition| {
            let connection = self.asked.database.fresh_connection();
            self.tables.values(connection, by_table, &key, condition)
        };
        let gone: HashSet<_> = match holders.leaving() {
            Some(leaving) => rows(leaving.clone()).await.map_err(transfer)?.into_iter().collect(),
            None => HashSet::new(),
        };
        let staying: HashSet<Uuid> = rows(tenant_is(self.asked.source))
            .await
            .map_err(transfer)?
            .into_iter()
            .filter(|row| !gone.contains(row))
            .filter_map(|row| row.last()?.as_deref()?.parse().ok())
            .collect();
        // Dòng chỉ mượn không mang thứ nó dùng đi khỏi khách nguồn: phải có ít nhất một dòng được giao nó cùng đi.
        let taken = match lent {
            Some(lent) => {
                let lent = || Expr::col(Alias::new(lent));
                let handed = Condition::any().add(lent().is_null()).add(lent().eq(false));
                let condition = Condition::all().add(condition.clone()).add(handed);
                self.ids(by_table, by_column, condition).await?
            }
            None => going.clone(),
        };
        let leaving: Vec<Uuid> = taken.difference(&staying).copied().collect();
        let going: Vec<Uuid> = going.into_iter().collect();
        Ok(Treatment::Select {
            mode: Mode::Move,
            condition: self.listed("id", &going),
            leaving: Some(self.listed("id", &leaving)),
        })
    }

    /// Split: the IDs of the rows of `table` held above the branch that come too: `all` of them, or those that a row
    /// which travels points to (`used_by`: table, column) and the rows above those in the table's own tree (`parent`).
    async fn shared(
        &mut self,
        table: &str,
        column: &str,
        parent: Option<&'static str>,
        used_by: &[(&'static str, &'static str)],
        all: bool,
    ) -> Result<Vec<Uuid>, Error> {
        let above = self.above_branch(column);
        if all {
            return Ok(self.ids(table, "id", above).await?.into_iter().collect());
        }
        let mut wanted: Vec<Uuid> = Vec::new();
        for (by_table, by_column) in used_by {
            match self.treatment(by_table).await? {
                Treatment::Select { condition, .. } => {
                    wanted.extend(self.ids(by_table, by_column, condition).await?);
                }
                Treatment::Leave => {}
                _ => return Err(not_plain(table, by_table)),
            }
        }
        let mut columns = vec!["id".to_owned()];
        if let Some(parent) = parent {
            // Dòng của chính nhánh có thể nằm dưới một dòng ở trên.
            wanted.extend(self.ids(table, parent, self.in_branch(column)).await?);
            columns.push(parent.to_owned());
        }
        let connection = self.asked.database.fresh_connection();
        let rows =
            self.tables.values(connection, table, &columns, above).await.map_err(transfer)?;
        // Chỉ dòng ở trên nhánh: dòng của nhánh khác mà nhánh này trỏ tới là dữ liệu của nhánh khác, không chép (kế
        // hoạch nêu ra).
        let above: BTreeMap<Uuid, Option<Uuid>> = rows
            .into_iter()
            .filter_map(|row| {
                let parent = row.get(1).and_then(|parent| parent.as_deref()?.parse().ok());
                Some((row[0].as_deref()?.parse().ok()?, parent))
            })
            .collect();
        let mut shared = BTreeSet::new();
        while let Some(id) = wanted.pop() {
            if let Some(parent) = above.get(&id)
                && shared.insert(id)
            {
                wanted.extend(*parent);
            }
        }
        Ok(shared.into_iter().collect())
    }
}

fn not_plain(table: &str, leader: &str) -> Error {
    Error::internal(format!(
        "table `{table}` travels with `{leader}`, whose rows are not chosen by a plain policy"
    ))
}

/// Rows of tenant `source` whose `column` is in `other_column` of the `other` rows that satisfy
/// `condition`.
fn follow(
    source: TenantId,
    column: &str,
    other: &str,
    other_column: &str,
    condition: Condition,
) -> Condition {
    tenant_is(source).add(
        Expr::col(Alias::new(column)).in_subquery(
            Query::select()
                .column(Alias::new(other_column))
                .from(Alias::new(other))
                .cond_where(condition)
                .to_owned(),
        ),
    )
}
