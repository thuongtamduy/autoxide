//! The organization tree within a tenant: head office → region → store / warehouse / seller…
//!
//! The kernel keeps the **structure** of the tree: two tenant-level tables, present in every database of the fleet:
//!
//! - `kernel_org_units`: one row per node: parent node, depth (root = 0), and the `writable` flag (`false`
//!   when the node is no longer active: pending approval, suspended, archived).
//! - `kernel_org_closure`: the ancestor-descendant table (closure table): one row per (ancestor, descendant)
//!   pair, with the distance; each node has one self-pointing row with distance 0. "Does node X belong to
//!   branch N" or "every record in branch N" is one indexed statement, with no recursion, behaving the same
//!   on SQLite and Postgres (no `ltree`, no `WITH RECURSIVE`).
//!
//! The **meaning** of a node (name, kind, status, address, settings) belongs to the `organizations` module.
//! The structure lives in the kernel because other modules filter their data by branch with one subquery on
//! `kernel_org_closure` ([`OrgTree::subtree_condition_on`]); a module must not read another module's tables
//! (architecture rule 1), but the kernel may.
//!
//! The root node of a tenant has an ID equal to the tenant's ID: tenant-level data carries
//! `org_id = tenant_id`, and upgrading old data only needs that assignment.
//!
//! Every function that changes the tree calls [`OrgTree::lock`] (locks the tenant's root row) BEFORE any
//! other row: moving a node and changing the status of the same tenant queue up, with no deadlock and no
//! cycle when two crossing move commands run at once.
use crate::time::Timestamp;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, JoinType, Query};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect, Set,
};
use uuid::Uuid;

use super::{OrgId, TenantContext, TenantId};
use crate::error::{Error, ErrorKind};
use crate::pagination::{Page, PageRequest, page_of};
use crate::rows;

pub(crate) mod unit {
    //! The `kernel_org_units` table.
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_org_units")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub tenant_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        /// `None` only at the root node.
        pub parent_id: Option<Uuid>,
        /// Distance to the root (root = 0).
        pub depth: i32,
        /// `false` when the node is inactive: neither the node nor its whole branch can be written.
        pub writable: bool,
        pub updated_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod closure {
    //! The `kernel_org_closure` table.
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_org_closure")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub tenant_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub ancestor_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub descendant_id: Uuid,
        /// Distance from ancestor to descendant (self-pointing row: 0).
        pub depth: i32,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

// `kernel_org_units` qua lớp `db` (chỉ hai cột cần cho trang nút): `Find::page` cho trang keyset theo id, bộ lọc khách
// do handle của khách tự thêm. Ánh xạ SeaORM ở trên vẫn là chỗ ghi cây.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_org_units", scope = tenant)]
struct UnitRow {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: crate::db::TenantKey,
}

/// Most nodes [`OrgTree::ancestors_of`] puts in one statement (one bound value per node).
const NODES_PER_STATEMENT: usize = 500;

/// ID of the root node of tenant `tenant` (equal to the tenant's ID).
pub const fn root_of(tenant: TenantId) -> OrgId {
    OrgId::from_uuid(tenant.as_uuid())
}

/// Tool for the organization tree structure. Every function takes a connection to the database that holds the
/// tenant's data (`tenant.database()`); functions that change the tree take a WRITE transaction
/// (`Database::begin_write`).
pub struct OrgTree;

impl OrgTree {
    /// Locks the tenant's root row until the end of `transaction`: every tree-changing command of the same
    /// tenant queues up. Call before any other row. A tenant with no root yet locks nothing (on SQLite the
    /// write permission on the whole database is held from the start of the transaction).
    pub async fn lock<C: crate::db::Executor>(
        transaction: &C,
        tenant: TenantId,
    ) -> Result<(), Error> {
        let transaction = &crate::db::Via::of(transaction);
        rows::lock_one(transaction, unit_by_id(tenant, root_of(tenant))).await?;
        Ok(())
    }

    /// Creates the tenant's root node (ID = the tenant's ID) if missing; re-runnable.
    pub async fn insert_root<C: crate::db::Executor>(
        transaction: &C,
        tenant: TenantId,
    ) -> Result<OrgId, Error> {
        let transaction = &crate::db::Via::of(transaction);
        let root = root_of(tenant);
        if unit_by_id(tenant, root).one(transaction).await?.is_some() {
            return Ok(root);
        }
        insert_unit(transaction, tenant, root, None, 0).await?;
        insert_closure(transaction, tenant, root, root, 0).await?;
        Ok(root)
    }

    /// Adds node `id` under `parent`; a tree deeper than `max_depth` levels (root = 0) gives
    /// `org_depth_exceeded`. A new node is writable; for an inactive node, also call
    /// [`set_writable`](Self::set_writable) in the same transaction.
    pub async fn insert<C: crate::db::Executor>(
        transaction: &C,
        tenant: TenantId,
        id: OrgId,
        parent: OrgId,
        max_depth: u8,
    ) -> Result<(), Error> {
        let transaction = &crate::db::Via::of(transaction);
        // Khoá gốc (như `lock`) và đọc cha trong một câu thay vì hai: gốc khoá trước (`root_first`; Postgres khoá
        // theo thứ tự đã sắp), cha khoá sau. Khoá cha thêm không làm ai chờ thêm: mọi bên khoá một nút đều khoá gốc
        // trước, nên khi tới lượt khoá cha thì không ai khác còn giữ nó. Đã chờ khoá thì Postgres đọc lại bản mới nhất
        // của dòng bị khoá (cha vừa bị dời: độ sâu mới).
        let root = root_of(tenant);
        let locked = unit::Entity::find()
            .filter(unit::Column::TenantId.eq(tenant.as_uuid()))
            .filter(unit::Column::Id.is_in([root.as_uuid(), parent.as_uuid()]))
            .order_by_desc(root_first(root))
            .lock_exclusive()
            .all(transaction)
            .await?
            .into_iter()
            .find(|row| row.id == parent.as_uuid());
        let parent_row = match locked {
            Some(row) => row,
            // Câu trên chạy theo ảnh chụp lúc nó bắt đầu: cha vừa được bên giữ khoá gốc tạo (người gọi không `lock`
            // trước) thì không có trong đó. Gốc đã khoá: đọc lại bằng một câu mới.
            None => find_unit(transaction, tenant, parent).await?,
        };
        let depth = parent_row.depth + 1;
        if depth > i32::from(max_depth) {
            return Err(depth_exceeded(max_depth));
        }
        insert_unit(transaction, tenant, id, Some(parent), depth).await?;
        // Tổ tiên của nút mới = tổ tiên của cha (kể cả cha) + chính nó. Nhánh chỉ dài tối đa
        // `max_depth` dòng nên đọc vào bộ nhớ.
        let ancestors = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::DescendantId.eq(parent.as_uuid()))
            .all(transaction)
            .await?;
        let mut rows: Vec<closure::ActiveModel> = ancestors
            .into_iter()
            .map(|row| closure_row(tenant, row.ancestor_id, id.as_uuid(), row.depth + 1))
            .collect();
        rows.push(closure_row(tenant, id.as_uuid(), id.as_uuid(), 0));
        closure::Entity::insert_many(rows).exec(transaction).await?;
        Ok(())
    }

    /// Moves node `id` (with its whole branch) under `new_parent`. The root cannot be moved
    /// (`org_root_immutable`); moving into itself or its own branch → `org_cycle`; a tree deeper than
    /// `max_depth` → `org_depth_exceeded`.
    pub async fn move_subtree<C: crate::db::Executor>(
        transaction: &C,
        tenant: TenantId,
        id: OrgId,
        new_parent: OrgId,
        max_depth: u8,
    ) -> Result<(), Error> {
        let transaction = &crate::db::Via::of(transaction);
        Self::lock(transaction, tenant).await?;
        let node = find_unit(transaction, tenant, id).await?;
        if node.parent_id.is_none() {
            return Err(root_immutable());
        }
        let parent = find_unit(transaction, tenant, new_parent).await?;
        if node.parent_id == Some(new_parent.as_uuid()) {
            return Ok(());
        }
        let tenant_uuid = tenant.as_uuid();
        let subtree = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(tenant_uuid))
            .filter(closure::Column::AncestorId.eq(id.as_uuid()));
        if subtree
            .clone()
            .filter(closure::Column::DescendantId.eq(new_parent.as_uuid()))
            .count(transaction)
            .await?
            > 0
        {
            return Err(cycle());
        }
        // Chiều cao của nhánh: khoảng cách xa nhất từ `id` tới con cháu.
        let height: Option<i32> = subtree
            .clone()
            .select_only()
            .column_as(closure::Column::Depth.max(), "height")
            .into_tuple()
            .one(transaction)
            .await?
            .flatten();
        let new_depth = parent.depth + 1;
        if new_depth + height.unwrap_or(0) > i32::from(max_depth) {
            return Err(depth_exceeded(max_depth));
        }

        // 1. Bỏ các cặp (tổ tiên ngoài nhánh, con cháu trong nhánh). Subquery được tính trước khi
        //    xoá trên cả hai database (không tương quan với dòng đang xoá).
        let in_subtree = || {
            Query::select()
                .column(closure::Column::DescendantId)
                .from(closure::Entity)
                .and_where(closure::Column::TenantId.eq(tenant_uuid))
                .and_where(closure::Column::AncestorId.eq(id.as_uuid()))
                .to_owned()
        };
        closure::Entity::delete_many()
            .filter(closure::Column::TenantId.eq(tenant_uuid))
            .filter(closure::Column::DescendantId.in_subquery(in_subtree()))
            .filter(closure::Column::AncestorId.not_in_subquery(in_subtree()))
            .exec(transaction)
            .await?;

        // 2. Nối mọi tổ tiên của cha mới (gồm cha mới) với mọi nút trong nhánh: tích chéo hai lượt
        //    đọc bảng tổ tiên (viết bằng `INNER JOIN … ON` điều kiện của lượt thứ hai).
        let (a, d) = (Alias::new("a"), Alias::new("d"));
        let pairs = Query::select()
            .expr(Expr::val(tenant_uuid))
            .column((a.clone(), closure::Column::AncestorId))
            .column((d.clone(), closure::Column::DescendantId))
            .expr(
                Expr::col((a.clone(), closure::Column::Depth))
                    .add(Expr::col((d.clone(), closure::Column::Depth)))
                    .add(1),
            )
            .from_as(closure::Entity, a.clone())
            .join_as(
                JoinType::InnerJoin,
                closure::Entity,
                d.clone(),
                Condition::all()
                    .add(Expr::col((d.clone(), closure::Column::TenantId)).eq(tenant_uuid))
                    .add(Expr::col((d, closure::Column::AncestorId)).eq(id.as_uuid())),
            )
            .and_where(Expr::col((a.clone(), closure::Column::TenantId)).eq(tenant_uuid))
            .and_where(Expr::col((a, closure::Column::DescendantId)).eq(new_parent.as_uuid()))
            .to_owned();
        let insert = Query::insert()
            .into_table(closure::Entity)
            .columns([
                closure::Column::TenantId,
                closure::Column::AncestorId,
                closure::Column::DescendantId,
                closure::Column::Depth,
            ])
            .select_from(pairs)
            .map_err(Error::internal)?
            .to_owned();
        let backend = transaction.get_database_backend();
        transaction.execute_raw(backend.build(&insert)).await?;

        // 3. Độ sâu của cả nhánh đổi cùng một lượng; cha của `id` đổi.
        let delta = new_depth - node.depth;
        let now = Timestamp::now();
        unit::Entity::update_many()
            .col_expr(unit::Column::Depth, Expr::col(unit::Column::Depth).add(delta))
            .col_expr(unit::Column::UpdatedAt, Expr::val(now))
            .filter(unit::Column::TenantId.eq(tenant_uuid))
            .filter(unit::Column::Id.in_subquery(in_subtree()))
            .exec(transaction)
            .await?;
        unit::Entity::update_many()
            .col_expr(unit::Column::ParentId, Expr::val(Some(new_parent.as_uuid())))
            .filter(unit::Column::TenantId.eq(tenant_uuid))
            .filter(unit::Column::Id.eq(id.as_uuid()))
            .exec(transaction)
            .await?;
        Ok(())
    }

    /// Sets the writable flag of node `id` (the `organizations` module calls it when the node status changes).
    pub async fn set_writable<C: crate::db::Executor>(
        transaction: &C,
        tenant: TenantId,
        id: OrgId,
        writable: bool,
    ) -> Result<(), Error> {
        let transaction = &crate::db::Via::of(transaction);
        Self::lock(transaction, tenant).await?;
        let mut row: unit::ActiveModel = find_unit(transaction, tenant, id).await?.into();
        row.writable = Set(writable);
        row.updated_at = Set(Timestamp::now());
        row.update(transaction).await?;
        Ok(())
    }

    /// The ancestor chain of node `id`, **including itself**, nearest first, root last. Empty when the node
    /// is not in the tree.
    pub async fn ancestors<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
    ) -> Result<Vec<OrgId>, Error> {
        let connection = &crate::db::Via::of(connection);
        let rows = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::DescendantId.eq(id.as_uuid()))
            .order_by_asc(closure::Column::Depth)
            .all(connection)
            .await?;
        Ok(rows.into_iter().map(|row| OrgId::from_uuid(row.ancestor_id)).collect())
    }

    /// Whether `id` is a unit of `tenant`: the tenant's root (which exists even before a tree is built) or a
    /// node of its tree. A permission decision uses it so that a caller with a tenant-wide grant cannot
    /// attach a record to a unit that does not exist or belongs to another tenant.
    pub async fn contains<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
    ) -> Result<bool, Error> {
        let connection = &crate::db::Via::of(connection);
        if id == root_of(tenant) {
            return Ok(true);
        }
        let count = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::DescendantId.eq(id.as_uuid()))
            .filter(closure::Column::AncestorId.eq(id.as_uuid()))
            .count(connection)
            .await?;
        Ok(count > 0)
    }

    /// Like [`contains`](Self::contains), as an error: 404 `org_not_found` when `id` is not a unit of `tenant`.
    /// For a module that takes a unit from the caller outside a permission decision (a public endpoint, a
    /// unit used only as a label).
    pub async fn ensure_exists<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
    ) -> Result<(), Error> {
        let connection = &crate::db::Via::of(connection);
        if Self::contains(connection, tenant, id).await? { Ok(()) } else { Err(org_not_found(id)) }
    }

    /// Whether node `id` belongs to the branch of one of `roots` (including those nodes themselves).
    pub async fn is_within<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
        roots: &[OrgId],
    ) -> Result<bool, Error> {
        let connection = &crate::db::Via::of(connection);
        if roots.is_empty() {
            return Ok(false);
        }
        let count = closure::Entity::find()
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::DescendantId.eq(id.as_uuid()))
            .filter(closure::Column::AncestorId.is_in(roots.iter().map(OrgId::as_uuid)))
            .count(connection)
            .await?;
        Ok(count > 0)
    }

    /// `Ok` when node `id` and all its ancestors are writable; otherwise `org_frozen`. A node not in the tree
    /// (the tenant has not built a tree) counts as writable. Call INSIDE the module's write transaction:
    /// checking first and then opening the transaction leaves a gap between the two moments.
    ///
    /// Postgres: the rows of the ancestor chain are share-locked (`FOR SHARE`) until the transaction ends, so
    /// a node-locking command ([`set_writable`](Self::set_writable)) waits for every write in progress to
    /// finish; a write that starts after the locking command commits sees the new flag. SQLite: the write
    /// transaction already holds the write permission on the whole database.
    pub async fn ensure_writable<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
    ) -> Result<(), Error> {
        let connection = &crate::db::Via::of(connection);
        let lineage = Query::select()
            .column(closure::Column::AncestorId)
            .from(closure::Entity)
            .and_where(closure::Column::TenantId.eq(tenant.as_uuid()))
            .and_where(closure::Column::DescendantId.eq(id.as_uuid()))
            .to_owned();
        // Khoá dòng gốc trước (như `lock`, nhưng chia sẻ): cùng thứ tự khoá với lệnh đổi cây —
        // gốc rồi mới tới nút khác — nên không deadlock. Câu riêng, không gộp vào câu đọc nhánh: câu đọc nhánh phải
        // chạy SAU khi chờ khoá gốc xong, để thấy nhánh mới nhất (nút vừa bị dời dưới một nút đã đóng băng).
        unit_by_id(tenant, root_of(tenant)).lock_shared().one(connection).await?;
        let rows = unit::Entity::find()
            .filter(unit::Column::TenantId.eq(tenant.as_uuid()))
            .filter(unit::Column::Id.in_subquery(lineage))
            .order_by_asc(unit::Column::Id)
            .lock_shared()
            .all(connection)
            .await?;
        if rows.iter().any(|row| !row.writable) {
            return Err(org_frozen(id));
        }
        Ok(())
    }

    /// Like [`ensure_writable`](Self::ensure_writable) but read-only, no lock: for places with no write
    /// transaction (an early check before opening a transaction, read connections). It cannot block a
    /// node-locking command in between: the actual write should still re-check with `ensure_writable` inside
    /// the transaction.
    pub async fn ensure_writable_unlocked<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        id: OrgId,
    ) -> Result<(), Error> {
        let connection = &crate::db::Via::of(connection);
        let lineage = Query::select()
            .column(closure::Column::AncestorId)
            .from(closure::Entity)
            .and_where(closure::Column::TenantId.eq(tenant.as_uuid()))
            .and_where(closure::Column::DescendantId.eq(id.as_uuid()))
            .to_owned();
        let frozen = unit::Entity::find()
            .filter(unit::Column::TenantId.eq(tenant.as_uuid()))
            .filter(unit::Column::Id.in_subquery(lineage))
            .filter(unit::Column::Writable.eq(false))
            .count(connection)
            .await?;
        if frozen > 0 {
            return Err(org_frozen(id));
        }
        Ok(())
    }

    /// Those of `ids` that cannot be written now, because the node itself or one above it is locked: the ones
    /// [`ensure_writable_unlocked`](Self::ensure_writable_unlocked) refuses, asked in one statement per 500 nodes. For a
    /// list or a screen that shows the state of many units. A node not in the tree counts as writable. Takes no lock:
    /// a write still calls [`ensure_writable`](Self::ensure_writable) in its own transaction.
    pub async fn frozen_among<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        ids: &[OrgId],
    ) -> Result<std::collections::HashSet<OrgId>, Error> {
        let connection = &crate::db::Via::of(connection);
        let mut frozen = std::collections::HashSet::new();
        for chunk in ids.chunks(NODES_PER_STATEMENT) {
            let locked = Query::select()
                .column(unit::Column::Id)
                .from(unit::Entity)
                .and_where(unit::Column::TenantId.eq(tenant.as_uuid()))
                .and_where(unit::Column::Writable.eq(false))
                .to_owned();
            let found: Vec<Uuid> = closure::Entity::find()
                .select_only()
                .column(closure::Column::DescendantId)
                .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
                .filter(closure::Column::DescendantId.is_in(chunk.iter().map(OrgId::as_uuid)))
                .filter(closure::Column::AncestorId.in_subquery(locked))
                .distinct()
                .into_tuple()
                .all(connection)
                .await?;
            frozen.extend(found.into_iter().map(OrgId::from_uuid));
        }
        Ok(frozen)
    }

    /// One page of the units of `tenant`'s tree by unit id (`order=desc` reverses it), with the same keyset rules
    /// as the rest of the API: for a figure per unit (people, records) computed one page at a time with
    /// [`ancestors_of`](Self::ancestors_of). The root is a unit like the others; a tenant that has not built a tree
    /// has one unit, its root. Read on the tenant's read handle.
    pub async fn units_page(
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<OrgId>, Error> {
        use crate::db::Queries as _;
        let units = tenant.db().read().find::<UnitRow>().page(UnitRow::ID, page).await?;
        // Khách chưa dựng cây không có dòng nào, kể cả gốc: trang đầu (chưa có con trỏ) là riêng nút gốc.
        if units.data.is_empty() && page.cursor().is_none() {
            return page_of(vec![root_of(tenant.id())], |id| id.to_string(), page);
        }
        Ok(units.map(|row| OrgId::from_uuid(row.id)))
    }

    /// The ancestors of each of `ids`, **including itself**: `(descendant, ancestor)` pairs, in no particular order.
    /// A node not in the tree has none. One indexed statement per 500 nodes, so any number of nodes stays under the
    /// databases' limit on bound values.
    pub async fn ancestors_of<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        ids: &[OrgId],
    ) -> Result<Vec<(OrgId, OrgId)>, Error> {
        let connection = &crate::db::Via::of(connection);
        let mut pairs = Vec::new();
        for chunk in ids.chunks(NODES_PER_STATEMENT) {
            let rows: Vec<(Uuid, Uuid)> = closure::Entity::find()
                .select_only()
                .column(closure::Column::DescendantId)
                .column(closure::Column::AncestorId)
                .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
                .filter(closure::Column::DescendantId.is_in(chunk.iter().map(OrgId::as_uuid)))
                .into_tuple()
                .all(connection)
                .await?;
            pairs.extend(rows.into_iter().map(|(descendant, ancestor)| {
                (OrgId::from_uuid(descendant), OrgId::from_uuid(ancestor))
            }));
        }
        Ok(pairs)
    }

    /// Every node in the branch of one of `roots` (including those nodes themselves), without duplicates; for
    /// places that must filter by branch in a database OTHER than the one holding the tree (e.g. a combined
    /// reporting store in the root tenant's database), where the subquery of
    /// `subtree_condition_on` cannot run.
    pub async fn descendants<C: crate::db::Executor>(
        connection: &C,
        tenant: TenantId,
        roots: &[OrgId],
    ) -> Result<Vec<OrgId>, Error> {
        let connection = &crate::db::Via::of(connection);
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<Uuid> = closure::Entity::find()
            .select_only()
            .column(closure::Column::DescendantId)
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::AncestorId.is_in(roots.iter().map(OrgId::as_uuid)))
            .distinct()
            .into_tuple()
            .all(connection)
            .await?;
        Ok(rows.into_iter().map(OrgId::from_uuid).collect())
    }

    /// The `db` layer's condition "column `column` is a node in the branch of one of `roots`", the same subquery
    /// as `subtree_condition_on`: `query.filter(OrgTree::subtree(&tenant, &roots,
    /// Row::ORG_ID))`. It carries `tenant`: a query of another tenant's handle refuses it. The column may be
    /// nullable (`Option<Uuid>`): a row whose unit is `NULL` is in no branch — and, as in SQL, not outside one either:
    /// `!OrgTree::subtree(…)` drops `NULL` rows too, so add `column.is_null()` yourself when they must stay.
    pub fn subtree<R: crate::db::Record, K: crate::data::db::value::UuidKey>(
        tenant: &super::TenantContext,
        roots: &[OrgId],
        column: crate::db::Col<R, K>,
    ) -> crate::db::Cond<R> {
        let descendants = Query::select()
            .column(closure::Column::DescendantId)
            .from(closure::Entity)
            .and_where(closure::Column::AncestorId.is_in(roots.iter().map(OrgId::as_uuid)))
            .to_owned();
        column.in_kernel_sub(descendants, tenant)
    }

    /// SeaORM condition "column is a node in the branch of one of `roots`": `column IN (SELECT descendant_id FROM
    /// kernel_org_closure WHERE tenant_id = … AND ancestor_id IN …)` — one indexed subquery, without pouring the ID list
    /// into memory. `column` is given as an expression (the `db` layer).
    pub(crate) fn subtree_condition_on(
        tenant: TenantId,
        roots: &[OrgId],
        column: Expr,
    ) -> Condition {
        let descendants = Query::select()
            .column(closure::Column::DescendantId)
            .from(closure::Entity)
            .and_where(closure::Column::TenantId.eq(tenant.as_uuid()))
            .and_where(closure::Column::AncestorId.is_in(roots.iter().map(OrgId::as_uuid)))
            .to_owned();
        Condition::all().add(column.in_subquery(descendants))
    }
}

/// Template for "tree-inherited value": the value of the nearest node that has a value. `ancestors` nearest
/// first (as [`OrgTree::ancestors`]), `values` are the (node, value) pairs already set. Returns the source
/// node together with the value.
pub fn nearest<T>(
    ancestors: &[OrgId],
    values: impl IntoIterator<Item = (OrgId, T)>,
) -> Option<(OrgId, T)> {
    let mut best: Option<(usize, OrgId, T)> = None;
    for (org, value) in values {
        if let Some(rank) = ancestors.iter().position(|ancestor| *ancestor == org)
            && best.as_ref().is_none_or(|(current, _, _)| rank < *current)
        {
            best = Some((rank, org, value));
        }
    }
    best.map(|(_, org, value)| (org, value))
}

// Sắp dòng gốc lên đầu (`ORDER BY id = <gốc> DESC`): câu khoá nhiều nút khoá gốc trước, như `OrgTree::lock`.
fn root_first(root: OrgId) -> Expr {
    Expr::col(unit::Column::Id).eq(root.as_uuid())
}

fn unit_by_id(tenant: TenantId, id: OrgId) -> sea_orm::Select<unit::Entity> {
    unit::Entity::find()
        .filter(unit::Column::TenantId.eq(tenant.as_uuid()))
        .filter(unit::Column::Id.eq(id.as_uuid()))
}

async fn find_unit<C: ConnectionTrait>(
    connection: &C,
    tenant: TenantId,
    id: OrgId,
) -> Result<unit::Model, Error> {
    unit_by_id(tenant, id).one(connection).await?.ok_or_else(|| org_not_found(id))
}

async fn insert_unit<C: ConnectionTrait>(
    connection: &C,
    tenant: TenantId,
    id: OrgId,
    parent: Option<OrgId>,
    depth: i32,
) -> Result<(), Error> {
    unit::ActiveModel {
        tenant_id: Set(tenant.as_uuid()),
        id: Set(id.as_uuid()),
        parent_id: Set(parent.map(|parent| parent.as_uuid())),
        depth: Set(depth),
        writable: Set(true),
        updated_at: Set(Timestamp::now()),
    }
    .insert(connection)
    .await?;
    Ok(())
}

async fn insert_closure<C: ConnectionTrait>(
    connection: &C,
    tenant: TenantId,
    ancestor: OrgId,
    descendant: OrgId,
    depth: i32,
) -> Result<(), Error> {
    closure_row(tenant, ancestor.as_uuid(), descendant.as_uuid(), depth).insert(connection).await?;
    Ok(())
}

fn closure_row(
    tenant: TenantId,
    ancestor: Uuid,
    descendant: Uuid,
    depth: i32,
) -> closure::ActiveModel {
    closure::ActiveModel {
        tenant_id: Set(tenant.as_uuid()),
        ancestor_id: Set(ancestor),
        descendant_id: Set(descendant),
        depth: Set(depth),
    }
}

pub(crate) fn org_not_found(id: OrgId) -> Error {
    Error::not_found("org_not_found", "There is no organization unit `{id}` in this tenant.")
        .with_param("id", id.as_uuid())
}

pub(crate) fn org_frozen(id: OrgId) -> Error {
    Error::forbidden(
        "org_frozen",
        "The organization unit `{org}` (or a unit above it) is pending, suspended or archived, so \
         nothing can be written there. Activate it first.",
    )
    .with_param("org", id.as_uuid())
}

fn depth_exceeded(max: u8) -> Error {
    Error::new(
        ErrorKind::Validation,
        "org_depth_exceeded",
        "The organization tree may be at most {max} levels deep. Choose a parent higher up.",
    )
    .with_param("max", max)
}

fn cycle() -> Error {
    Error::new(
        ErrorKind::Validation,
        "org_cycle",
        "A unit cannot be moved into itself or into one of its own sub-units. Choose another parent.",
    )
}

/// Error `org_root_immutable` (409): the root node cannot be moved, locked or archived. Modules that manage
/// the tree share this code.
pub fn root_immutable() -> Error {
    Error::conflict(
        "org_root_immutable",
        "The root unit of a tenant cannot be moved, suspended or archived.",
    )
}

/// A tenant's organization tree as the kernel sees it: it only asks "does this node belong to the tenant".
/// The module that holds the organization tree publishes `context.provide::<dyn OrgNodes>(…)` in
/// `Module::start`; until a module publishes it, the kernel treats the tenant as having no nodes (e.g. a
/// domain can only be attached to `null`).
///
/// Distinct from `OrgDirectory` of the `organizations` module (the full contract of the organization
/// tree for other modules): this is the narrow part the kernel needs, and the kernel depends on no module.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait OrgNodes: Send + Sync {
    /// `org` is a node (still usable) in the organization tree of tenant `tenant`.
    async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error>;
}
