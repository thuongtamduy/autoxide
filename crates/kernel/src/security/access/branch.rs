//! "Node X is in the branch of one of these nodes", as every permission decision reads it.
//!
//! The tenant's root is a unit of the tenant even before an organization tree is built (`OrgTree::contains`), but
//! the closure table has no row for it until then. A grant of depth `subtree` at the root must still reach the root
//! itself, as it does once the tree exists. Only the root is special: a node that is not in the tree is in no branch,
//! not even its own. (A node fence at the root never gets here: `Principal::fence` drops it.)

use std::collections::HashSet;

use sea_orm::sea_query::{Condition, Expr, ExprTrait as _};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::error::Error;
use crate::tenancy::org_tree::closure;
use crate::tenancy::{OrgId, OrgTree, TenantId, root_of};

// Vì sao không sửa thẳng `OrgTree::is_within`: hàm đó là tra bảng closure thuần cho mọi module; luật "gốc luôn là một
// nút, kể cả khi chưa dựng cây" là luật của quyết định quyền, nên đặt ở đây và mọi đường quyết trong `access` dùng chung.

/// Whether node `id` is in the branch of one of `roots` (those nodes included). The root of `tenant` is in its own
/// branch even when the tenant has no tree yet.
pub(super) async fn within<D: crate::db::Executor>(
    db: &D,
    tenant: TenantId,
    id: OrgId,
    roots: &[OrgId],
) -> Result<bool, Error> {
    if id == root_of(tenant) && roots.contains(&id) {
        return Ok(true);
    }
    OrgTree::is_within(db, tenant, id, roots).await
}

/// SQL condition with the meaning of [`within`]: column `org` is a node in the branch of one of `roots`; when the
/// tenant's root is one of `roots`, the root itself matches even without a closure row.
pub(super) fn condition_on(tenant: TenantId, roots: &[OrgId], org: Expr) -> Condition {
    let root = root_of(tenant);
    let subtree = OrgTree::subtree_condition_on(tenant, roots, org.clone());
    if roots.contains(&root) {
        Condition::any().add(subtree).add(org.eq(root.as_uuid()))
    } else {
        subtree
    }
}

/// Most units looked up in one query (SQLite allows a limited number of parameters per statement).
const CHUNK: usize = 500;

/// [`within`] for many nodes at once: the nodes of `ids` that are in the branch of one of `roots`, with one query per
/// [`CHUNK`] nodes instead of one per node.
pub(super) async fn within_many<D: crate::db::Executor>(
    db: &D,
    tenant: TenantId,
    ids: &[OrgId],
    roots: &[OrgId],
) -> Result<HashSet<OrgId>, Error> {
    let mut inside = HashSet::new();
    if ids.is_empty() || roots.is_empty() {
        return Ok(inside);
    }
    let root = root_of(tenant);
    if roots.contains(&root) && ids.contains(&root) {
        inside.insert(root);
    }
    let ancestors = Expr::col(closure::Column::AncestorId).is_in(roots.iter().map(OrgId::as_uuid));
    inside.extend(descendants(db, tenant, ids, ancestors).await?);
    Ok(inside)
}

/// `OrgTree::contains` for many nodes at once: the nodes of `ids` that are units of `tenant` (the root, or a node
/// of its tree), with one query per [`CHUNK`] nodes.
pub(super) async fn existing_many<D: crate::db::Executor>(
    db: &D,
    tenant: TenantId,
    ids: &[OrgId],
) -> Result<HashSet<OrgId>, Error> {
    let root = root_of(tenant);
    let mut found: HashSet<OrgId> = ids.iter().copied().filter(|id| *id == root).collect();
    // Như `OrgTree::contains`: dòng closure của chính nút (tổ tiên = nút).
    let itself = Expr::col(closure::Column::AncestorId).equals(closure::Column::DescendantId);
    found.extend(descendants(db, tenant, ids, itself).await?);
    Ok(found)
}

/// The nodes of `ids` that have a closure row in `tenant` matching `extra`.
async fn descendants<D: crate::db::Executor>(
    db: &D,
    tenant: TenantId,
    ids: &[OrgId],
    extra: Expr,
) -> Result<Vec<OrgId>, Error> {
    let db = &crate::db::Via::of(db);
    let mut found = Vec::new();
    for chunk in ids.chunks(CHUNK) {
        let rows: Vec<Uuid> = closure::Entity::find()
            .select_only()
            .column(closure::Column::DescendantId)
            .distinct()
            .filter(closure::Column::TenantId.eq(tenant.as_uuid()))
            .filter(closure::Column::DescendantId.is_in(chunk.iter().map(OrgId::as_uuid)))
            .filter(extra.clone())
            .into_tuple()
            .all(db)
            .await?;
        found.extend(rows.into_iter().map(OrgId::from_uuid));
    }
    Ok(found)
}
