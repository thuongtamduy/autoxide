//! Rows attached to an organization unit that is not in the tenant's tree: written before the permission
//! decision required the unit to exist, with a made-up unit or a unit of another tenant. A caller with a
//! tenant-wide grant still sees them in lists, but opening, changing or deleting one by id answers 403 / 404,
//! because every decision on a unit now requires the unit to be in the tree. The operator lists them, then
//! attaches them to a real unit (`autoxide tenant stray-units`).
//
// Bảng nào có cột `org_id` UUID thì tự được xét, module không phải khai gì; bảng mà đơn vị quyết định quyền thì module khai
// (`Manifest::access_scoped`) để không bao giờ bị xét. Câu lệnh chỉ dùng `NOT IN (SELECT …)`
// và `GROUP BY`, chạy như nhau trên SQLite và Postgres.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, SelectStatement};
use serde::Serialize;
use uuid::Uuid;

use super::admin::TenantAdmin;
use crate::database::Database;
use crate::error::Error;
use crate::event::{Actor, Event, EventInfo};
use crate::tenancy::{OrgId, OrgTree, TenantId, TenantStatus, errors, root_of};
use crate::transfer::{TableKind, TenantTables};

pub(crate) const STRAY_UNITS_ATTACHED: EventInfo = EventInfo::of::<StrayUnitsAttached>(
    "An operator attached the rows of one table that named a unit outside the organization tree to a unit of it.",
);

/// The column that attaches a row to a unit of the organization tree.
const UNIT: &str = "org_id";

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

/// Payload of `kernel.stray_units_attached`: an operator attached the rows of one table to a unit.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct StrayUnitsAttached {
    /// The table.
    table: String,
    /// The column naming the unit.
    column: String,
    /// The unit the rows were attached to.
    org_id: Uuid,
    /// How many rows named a unit outside the tree before the change.
    rows: u64,
}

impl Event for StrayUnitsAttached {
    const NAME: &'static str = "kernel.stray_units_attached";
}

impl TenantAdmin {
    /// Every unit that rows of `tenant` are attached to but that is not in its organization tree, by table,
    /// changing nothing.
    pub async fn stray_units(&self, tenant: TenantId) -> Result<Vec<StrayUnit>, Error> {
        let context = self.registry().tenant(tenant).await?;
        let database = context.database();
        let mut found = Vec::new();
        for table in self.unit_tables(database).await? {
            let select = Query::select()
                .expr_as(Expr::col(Alias::new(UNIT)), Alias::new("org"))
                .expr_as(Expr::col(Alias::new(UNIT)).count(), Alias::new("rows"))
                .from(Alias::new(&table))
                .cond_where(stray(tenant))
                .group_by_col(Alias::new(UNIT))
                .to_owned();
            // Kết nối ghi: thấy mọi thay đổi đã commit (bản sao đọc có thể trễ).
            for row in database.write().query_all(&select).await? {
                let rows: i64 = row.try_get("", "rows")?;
                found.push(StrayUnit {
                    table: table.clone(),
                    column: UNIT.to_owned(),
                    org_id: row.try_get("", "org")?,
                    rows: u64::try_from(rows).unwrap_or_default(),
                });
            }
        }
        found.sort_by(|a, b| (&a.table, a.org_id).cmp(&(&b.table, b.org_id)));
        Ok(found)
    }

    /// Attaches the rows of tables `tables` of `tenant` whose unit is not in its organization tree to unit `to` (the
    /// tenant's root or a node of its tree; 404 `org_not_found` otherwise), one transaction per table; returns what
    /// was attached. The caller names each table on purpose: a unit can carry meaning (a rule, a bank account, a tax
    /// profile) that a bulk change must not move silently; a table that is not listed by
    /// [`stray_units`](Self::stray_units) is a validation error. A table whose rows cannot move (e.g. the unit is part
    /// of a unique key and `to` already has its row) stops the run with that table named; the tables before it stay
    /// done, and running again picks up from there. Refused unless the tenant is active or
    /// suspended — checked again inside each table's transaction — and each table's change records the event
    /// `kernel.stray_units_attached` in the same transaction; and (403 `org_frozen`) when `to` is in a branch closed to
    /// changes.
    pub async fn attach_stray_units(
        &self,
        tenant: TenantId,
        to: OrgId,
        tables: &[String],
    ) -> Result<Vec<StrayUnit>, Error> {
        let context = self.active(tenant).await?;
        let database = context.database().clone();
        OrgTree::ensure_exists(&context.db().read(), tenant, to).await?;
        let found = self.stray_units(tenant).await?;
        let unknown: Vec<crate::error::FieldError> = tables
            .iter()
            .enumerate()
            .filter(|(_, table)| !found.iter().any(|unit| &unit.table == *table))
            .map(|(index, _)| {
                crate::error::FieldError::new(
                    format!("tables[{index}]"),
                    "invalid",
                    "has no row attached to a unit outside the tree",
                )
            })
            .collect();
        if tables.is_empty() || !unknown.is_empty() {
            return Err(Error::validation(if unknown.is_empty() {
                vec![crate::error::FieldError::new("tables", "required", "is required")]
            } else {
                unknown
            }));
        }
        let chosen: Vec<StrayUnit> =
            found.into_iter().filter(|unit| tables.contains(&unit.table)).collect();
        let mut named: Vec<&str> = chosen.iter().map(|unit| unit.table.as_str()).collect();
        named.dedup();
        for table in named {
            let transaction = database.begin_write().await?;
            // Khoá dòng khách và đòi không ai giữ lượt (`lease`) của nó: lần xoá hẳn khách giữ lượt trước khi xoá gì, nên hoặc nó đã
            // giữ và ta dừng ngay (không chờ nhau), hoặc nó phải chờ transaction này xong. Trạng thái không đủ: trong lúc xoá khách
            // vẫn là `suspended`.
            let lock = Query::select()
                .column(Alias::new("id"))
                .from(Alias::new("kernel_tenants"))
                .and_where(Expr::col(Alias::new("id")).eq(tenant.as_uuid()))
                .and_where(super::lease::free(transaction.get_database_backend())?)
                .lock_exclusive()
                .to_owned();
            if transaction.query_one(&lock).await?.is_none() {
                return Err(errors::tenant_maintenance(30));
            }
            let context = self.active(tenant).await?;
            // Đích phải ghi được (không nằm trong nhánh đang khoá), kiểm trong cùng transaction với lệnh ghi.
            OrgTree::ensure_writable(&crate::db::Raw::of(&transaction), tenant, to).await?;
            let update = Query::update()
                .table(Alias::new(table))
                .value(Alias::new(UNIT), to.as_uuid())
                .cond_where(stray(tenant))
                .to_owned();
            let changed = transaction.execute(&update).await.map_err(|error| {
                Error::internal(format!(
                    "could not attach the rows of `{table}` to unit {to}: {error}; attach them by hand \
                     (the unit may be part of a unique key), then run again"
                ))
            })?;
            // Vết kiểm toán của thao tác vận hành, cùng transaction với thay đổi: có dòng đổi thì có event, với số dòng
            // thật đã đổi (lượt chạy song song khác có thể đã gắn trước: 0 dòng thì không ghi gì).
            let rows = changed.rows_affected();
            if rows > 0 {
                let event = StrayUnitsAttached {
                    table: table.to_owned(),
                    column: UNIT.to_owned(),
                    org_id: to.as_uuid(),
                    rows,
                };
                self.outbox()
                    .record(
                        &crate::db::Raw::of(&transaction),
                        &context,
                        Actor::system(),
                        Some(format!("kernel.tenant:{tenant}")),
                        &event,
                    )
                    .await?;
            }
            transaction.commit().await?;
            tracing::info!(tenant = %tenant, table, to = %to, "stray units attached");
        }
        Ok(chosen)
    }

    // Khách đọc lại (không qua cache), chỉ khi đang hoạt động hay tạm khoá.
    async fn active(&self, tenant: TenantId) -> Result<crate::tenancy::TenantContext, Error> {
        self.registry().invalidate(tenant);
        let context = self.registry().tenant(tenant).await?;
        match context.status() {
            TenantStatus::Active | TenantStatus::Suspended => Ok(context),
            TenantStatus::Provisioning => Err(errors::tenant_maintenance(30)),
            status => Err(errors::tenant_status_final(status.as_str())),
        }
    }

    /// Tables of `database` whose rows name a unit as a label: those with a UUID column [`UNIT`], except the queues and
    /// the tables whose unit decides access (`Manifest::access_scoped`).
    async fn unit_tables(&self, database: &Database) -> Result<Vec<String>, Error> {
        let setup = self.setup()?;
        let (modules, control_plane) = setup.tenant_tables()?;
        // Đơn vị quyết định quyền (membership, rào của API key…): gắn lại về nút khác là cấp quyền — không xét.
        let access = setup.access_scoped()?;
        let tables = TenantTables::read(database, &modules, &control_plane)
            .await
            .map_err(|error| Error::internal(error.to_string()))?;
        Ok(tables
            .names()
            .into_iter()
            .filter(|table| {
                tables.kind(table) == TableKind::Data
                    && !access.contains(table)
                    && tables.is_uuid_column(table, UNIT)
            })
            .map(str::to_owned)
            .collect())
    }
}

/// Rows of `tenant` whose [`UNIT`] is neither the root nor a node of the tree.
fn stray(tenant: TenantId) -> Condition {
    let nodes: SelectStatement = Query::select()
        .column(Alias::new("descendant_id"))
        .from(Alias::new("kernel_org_closure"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    crate::transfer::tenant_is(tenant)
        .add(Expr::col(Alias::new(UNIT)).is_not_null())
        .add(Expr::col(Alias::new(UNIT)).ne(root_of(tenant).as_uuid()))
        .add(Expr::col(Alias::new(UNIT)).not_in_subquery(nodes))
}
