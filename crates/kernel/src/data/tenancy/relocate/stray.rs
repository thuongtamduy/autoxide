//! Rows attached to an organization unit that is not in the tenant's tree (P17): written before the permission
//! decision required the unit to exist (PT-8), with a made-up unit or a unit of another tenant. A caller with a
//! tenant-wide grant still sees them in lists, but opening, changing or deleting one by id answers 403 / 404,
//! because every decision on a unit now requires the unit to be in the tree. The operator lists them, then
//! attaches them to a real unit (`autoxide tenant stray-units`).
//
// Bảng nào mang đơn vị lấy từ chính sách dời khách (cột của `ByOrg`, hay cột `org_id` UUID) — cùng nguồn với
// tách khách, nên bảng mới của module tự được xét, không phải khai thêm. Câu lệnh chỉ dùng `NOT IN (SELECT …)`
// và `GROUP BY`, chạy như nhau trên SQLite và Postgres.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, SelectStatement};
use serde::Serialize;
use uuid::Uuid;

use super::TenantRelocations;
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantId, TenantStatus, root_of};

/// Rows of one table attached to one unit that is not in the tenant's organization tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct StrayUnit {
    /// The table.
    pub table: String,
    /// The column naming the unit.
    pub column: String,
    /// The unit, which is neither the tenant's root nor a node of its tree.
    pub org_id: Uuid,
    /// How many rows of the tenant name it.
    pub rows: u64,
}

impl TenantRelocations {
    /// Every unit that rows of `tenant` are attached to but that is not in its organization tree, by table,
    /// changing nothing.
    pub async fn stray_units(&self, tenant: TenantId) -> Result<Vec<StrayUnit>, Error> {
        let context = self.registry.tenant(tenant).await?;
        let database = context.database();
        let mut found = Vec::new();
        for (table, column) in self.unit_columns(database).await? {
            let select = Query::select()
                .expr_as(Expr::col(Alias::new(column)), Alias::new("org"))
                .expr_as(Expr::col(Alias::new(column)).count(), Alias::new("rows"))
                .from(Alias::new(&table))
                .cond_where(stray(tenant, column))
                .group_by_col(Alias::new(column))
                .to_owned();
            // Kết nối ghi: thấy mọi thay đổi đã commit (bản sao đọc có thể trễ).
            for row in database.write().query_all(&select).await? {
                let rows: i64 = row.try_get("", "rows")?;
                found.push(StrayUnit {
                    table: table.clone(),
                    column: column.to_owned(),
                    org_id: row.try_get("", "org")?,
                    rows: u64::try_from(rows).unwrap_or_default(),
                });
            }
        }
        found.sort_by(|a, b| (&a.table, a.org_id).cmp(&(&b.table, b.org_id)));
        Ok(found)
    }

    /// Attaches every row of `tenant` whose unit is not in its organization tree to unit `to` (the tenant's root
    /// or a node of its tree; 404 `org_not_found` otherwise), one transaction per table; returns what was
    /// attached. A table whose rows cannot move (e.g. the unit is part of a unique key and `to` already has its
    /// row) stops the run with that table named; the tables before it stay done, and running again picks up
    /// from there. Refused (409 `tenant_moving`) unless the tenant is active or suspended (it is being moved, split
    /// or merged), and (403 `org_frozen`) when `to` is in a branch closed to changes.
    pub async fn attach_stray_units(
        &self,
        tenant: TenantId,
        to: OrgId,
    ) -> Result<Vec<StrayUnit>, Error> {
        // Trạng thái đọc lại (không qua cache): khách đang dời, đang tách / gộp (bảo trì) thì không ghi gì.
        self.registry.invalidate(tenant);
        let context = self.registry.tenant(tenant).await?;
        if !matches!(context.status(), TenantStatus::Active | TenantStatus::Suspended) {
            return Err(crate::tenancy::errors::tenant_moving());
        }
        let database = context.database();
        OrgTree::ensure_exists(&context.db().read(), tenant, to).await?;
        let found = self.stray_units(tenant).await?;
        let mut tables: Vec<(&str, &str)> =
            found.iter().map(|unit| (unit.table.as_str(), unit.column.as_str())).collect();
        tables.dedup();
        for (table, column) in tables {
            let transaction = database.begin_write().await?;
            // Đích phải ghi được (không nằm trong nhánh đang khoá), kiểm trong cùng transaction với lệnh ghi.
            OrgTree::ensure_writable(&crate::db::Raw::of(&transaction), tenant, to).await?;
            let update = Query::update()
                .table(Alias::new(table))
                .value(Alias::new(column), to.as_uuid())
                .cond_where(stray(tenant, column))
                .to_owned();
            transaction.execute(&update).await.map_err(|error| {
                Error::internal(format!(
                    "could not attach the rows of `{table}` to unit {to}: {error}; attach them by hand \
                     (the unit may be part of a unique key), then run again"
                ))
            })?;
            transaction.commit().await?;
            tracing::info!(tenant = %tenant, table, to = %to, "stray units attached");
        }
        Ok(found)
    }

    /// Tables of `database` whose rows name a unit, with the column (see [`Policies::unit_column`]).
    ///
    /// [`Policies::unit_column`]: super::Policies::unit_column
    async fn unit_columns(
        &self,
        database: &Database,
    ) -> Result<Vec<(String, &'static str)>, Error> {
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let tables =
            crate::transfer::TenantTables::read(database, database, &modules, &control_plane)
                .await
                .map_err(|error| Error::internal(error.to_string()))?;
        let policies = self.setup.policies()?;
        Ok(tables
            .names()
            .into_iter()
            .filter_map(|table| {
                policies.unit_column(&tables, table).map(|column| (table.to_owned(), column))
            })
            .collect())
    }
}

/// Rows of `tenant` whose `column` names a unit that is neither the root nor a node of the tree.
fn stray(tenant: TenantId, column: &str) -> Condition {
    let nodes: SelectStatement = Query::select()
        .column(Alias::new("descendant_id"))
        .from(Alias::new("kernel_org_closure"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    crate::transfer::tenant_is(tenant)
        .add(Expr::col(Alias::new(column)).is_not_null())
        .add(Expr::col(Alias::new(column)).ne(root_of(tenant).as_uuid()))
        .add(Expr::col(Alias::new(column)).not_in_subquery(nodes))
}
