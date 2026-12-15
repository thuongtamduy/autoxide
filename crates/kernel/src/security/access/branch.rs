//! "Node X is in the branch of one of these nodes", as every permission decision reads it.
//!
//! The tenant's root is a unit of the tenant even before an organization tree is built (`OrgTree::contains`), but
//! the closure table has no row for it until then. A grant of depth `subtree` at the root must still reach the root
//! itself, as it does once the tree exists. Only the root is special: a node that is not in the tree is in no branch,
//! not even its own. (A node fence at the root never gets here: `Principal::fence` drops it.)

use sea_orm::sea_query::{Condition, Expr, ExprTrait as _};

use crate::error::Error;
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
