//! Narrowing a caller to what a snapshot of earlier permissions also allows — scope included.
//!
//! [`Principal::only`] keeps the permissions a list names, each with the grants (node, depth) the caller has now.
//! That is enough for an API key (the key carries names only), but not for something that snapshotted a whole
//! caller and runs later with the owner's CURRENT permissions (an automation rule): an owner who held
//! `orders.write` at one branch when the rule was saved and is later given it for the whole tenant would hand the
//! rule the wider reach. [`Principal::bounded_by`] keeps, per permission, only the part both callers reach.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::{Grant, Grants, PermissionCatalog, Principal, Scope};
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantContext, root_of};

impl Principal {
    /// Keeps only what `limit` also allows: per permission, the part of the tree both reach (a grant of one
    /// side inside a grant of the other keeps the narrower one; grants at unrelated units drop). An `own` grant means the
    /// records of ITS holder: it stays when the other side reaches everywhere it does, and `limit`'s stays only when both are
    /// the same person. A record shared with a unit still reaches the result only when both sides are a member of that unit (a side
    /// with every permission asks nothing of the other): the grant that stays may be the other side's. The node fence is
    /// the narrower of the two (fences on unrelated branches leave no grant), and the record fence of `limit` is
    /// kept. Every other property of `self` (user, tenant, credential, banned permissions) stays. A permission that is not
    /// `scoped` in `catalog` takes effect across the whole tenant whatever its grants, so having it on both
    /// sides keeps `self`'s grants; a name `catalog` does not know is treated as scoped. The result passes
    /// [`require_at_root`](Self::require_at_root) for a permission only when both sides do.
    ///
    /// Reads the tenant's organization tree only when one side has a `subtree` grant at a unit other than the
    /// other side's.
    #[autoxide_macros::unstable_pub]
    pub async fn bounded_by(
        mut self,
        tenant: &TenantContext,
        limit: &Principal,
        catalog: &PermissionCatalog,
    ) -> Result<Self, Error> {
        // Rào bản ghi của bản chụp (key chỉ bản ghi đã chọn) đi theo: không bao giờ rộng hơn lúc chụp.
        self.keep_record_fence_of(limit);
        // Trước khi đổi grant: tư cách thành viên của mỗi bên đọc từ grant của chính họ.
        self.keep_units_of(limit);
        let mut tree = Tree::new(tenant);
        // Rào nút của bản chụp (API key gắn một nhánh) cũng đi theo: giữ rào hẹp hơn của hai bên; hai nhánh rời nhau thì
        // không còn phần chung — không grant nào. Trước đây bên gọi phải tự `with_fence`, quên là thoát rào.
        if let Some(bound) = limit.fence {
            match self.fence {
                None => self.fence = Some(bound),
                Some(own) if own == bound || tree.within(own, bound).await? => {}
                Some(own) if tree.within(bound, own).await? => self.fence = Some(bound),
                Some(_) => {
                    self.grants = Grants::Only(Arc::new(BTreeMap::new()));
                    return Ok(self);
                }
            }
        }
        let Grants::Only(narrow) = &limit.grants else { return Ok(self) };
        let root = root_of(self.tenant);
        // `own` là "bản ghi của chính người đó": chỉ so được giữa hai bên cùng một người.
        let same_user = self.user_id() == limit.user_id();
        let mut kept: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
        for (name, bounds) in narrow.iter() {
            let current = match &self.grants {
                Grants::All => vec![Grant::new(root, Scope::Tenant)],
                Grants::Only(map) => map.get(name).cloned().unwrap_or_default(),
            };
            if current.is_empty() || bounds.is_empty() {
                continue;
            }
            let scoped = catalog
                .iter()
                .find(|permission| permission.name == name)
                .is_none_or(|permission| permission.is_scoped());
            if !scoped {
                kept.insert(name.clone(), current);
                continue;
            }
            let mut both = Vec::new();
            for a in &current {
                for b in bounds {
                    // Thành "bản ghi của `self`", thứ `limit` không với tới.
                    if b.scope == Scope::Own && !same_user {
                        continue;
                    }
                    let narrower = if tree.covers(*b, *a, same_user).await? {
                        Some(*a)
                    } else if tree.covers(*a, *b, same_user).await? {
                        Some(*b)
                    } else {
                        None
                    };
                    if let Some(grant) = narrower
                        && !both.contains(&grant)
                    {
                        both.push(grant);
                    }
                }
            }
            // `own` nằm ở mọi đơn vị nên không grant hẹp nào phủ được một mình: xét hợp các grant bên kia (cả cây, hay cả nhánh
            // của rào).
            for (own, other) in [(&current, bounds), (bounds, &current)] {
                for grant in own.iter().filter(|grant| grant.scope == Scope::Own) {
                    if both.contains(grant) || (std::ptr::eq(own, bounds) && !same_user) {
                        continue;
                    }
                    let within_fence = self.fence.map(|fence| Grant::new(fence, Scope::Subtree));
                    let reach = within_fence.unwrap_or(*grant);
                    if covered(tenant, other, reach, same_user).await? {
                        both.push(*grant);
                    }
                }
            }
            if !both.is_empty() {
                kept.insert(name.clone(), both);
            }
        }
        // Giữ ở gốc là quyền riêng (`require_at_root`), không phải chỉ là "rộng nhất": grant còn lại vẫn là phần chung đúng về
        // bản ghi, chỉ không tính là giữ ở gốc khi một bên không ở gốc.
        let off_root: BTreeSet<String> = kept
            .keys()
            .filter(|name| !(self.at_root(name) && limit.at_root(name)))
            .cloned()
            .collect();
        self.grants = Grants::Only(Arc::new(kept));
        self.off_root = Arc::new(off_root);
        Ok(self)
    }
}

/// Whether the grants `outer` together reach everything grant `inner` reaches (who approves an agent's
/// command must reach at least as far as the agent). One grant may cover `inner` alone; otherwise several `unit` /
/// `subtree` grants together cover a `subtree`, `tenant` or `own` grant when every unit of its branch (the whole tree
/// for `tenant` and `own`, whose records may sit at any unit) is reached by one of them. `same_user`: both sides are
/// the same person — only then does an `own` grant cover another `own` grant.
///
/// A record whose unit is not in the tenant's tree is not counted when several grants are put together: the per-record decision
/// refuses it at every depth, except to a `unit` or `own` grant at that very unit.
pub(crate) async fn covered(
    tenant: &TenantContext,
    outer: &[Grant],
    inner: Grant,
    same_user: bool,
) -> Result<bool, Error> {
    let mut tree = Tree::new(tenant);
    for grant in outer {
        if tree.covers(*grant, inner, same_user).await? {
            return Ok(true);
        }
    }
    // Hợp nhiều grant hẹp: chỉ `unit` (một nút) và `subtree` (cả nhánh) góp trọn nút; `own` chỉ góp bản ghi của một
    // người nên không góp gì. `unit` chỉ là một nút: đã xét ở trên.
    let branch = match inner.scope {
        Scope::Unit => return Ok(false),
        Scope::Subtree => inner.org,
        Scope::Tenant | Scope::Own => root_of(tenant.id()),
    };
    let pick = |scope: Scope| -> Vec<OrgId> {
        outer.iter().filter(|grant| grant.scope == scope).map(|grant| grant.org).collect()
    };
    let (units, subtrees) = (pick(Scope::Unit), pick(Scope::Subtree));
    if subtrees.is_empty() && units.len() < 2 {
        return Ok(false);
    }
    let read = crate::db::Raw::of(tenant.database().read());
    let needed = OrgTree::descendants(&read, tenant.id(), &[branch]).await?;
    if needed.is_empty() {
        // Nhánh chưa có trong cây (khách chưa dựng cây): không hợp nào phủ chắc được.
        return Ok(false);
    }
    let mut reached: HashSet<OrgId> = units.into_iter().collect();
    reached.extend(OrgTree::descendants(&read, tenant.id(), &subtrees).await?);
    Ok(needed.iter().all(|unit| reached.contains(unit)))
}

/// `grants` cut to what they reach inside the branch `fence` (an API key attached to a unit): for the approver check,
/// a SUPERSET of the fenced reach is safe (who decides must cover at least that). `own` becomes the whole branch (the
/// person's records inside it, which no narrower grant describes); a grant around the branch becomes the branch; a
/// grant outside it drops.
pub(crate) async fn within_fence(
    tenant: &TenantContext,
    grants: Vec<Grant>,
    fence: OrgId,
) -> Result<Vec<Grant>, Error> {
    let mut tree = Tree::new(tenant);
    let branch = Grant::new(fence, Scope::Subtree);
    let mut kept = Vec::new();
    for grant in grants {
        let cut = match grant.scope {
            Scope::Own => Some(branch),
            _ if tree.covers(branch, grant, true).await? => Some(grant),
            _ if tree.covers(grant, branch, true).await? => Some(branch),
            _ => None,
        };
        if let Some(cut) = cut
            && !kept.contains(&cut)
        {
            kept.push(cut);
        }
    }
    Ok(kept)
}

/// The tenant's tree, asked at most once per pair of units.
struct Tree<'a> {
    tenant: &'a TenantContext,
    memo: HashMap<(OrgId, OrgId), bool>,
}

impl<'a> Tree<'a> {
    fn new(tenant: &'a TenantContext) -> Self {
        Tree { tenant, memo: HashMap::new() }
    }

    /// Whether everything grant `inner` reaches is also reached by grant `outer`. Regions of the tree are
    /// either nested or apart, so "the narrower of two nested grants" is exactly their intersection.
    ///
    /// `own` reaches the person's own records at EVERY unit (and, on a table without an owner, the records of its
    /// unit), so no single `unit` / `subtree` grant covers it here, and it covers only an `own` grant of the same
    /// person at the same unit. (Several grants, or a `subtree` at the root, covering `tenant` / `own` together are left to
    /// [`covered`]: as an intersection, keeping `tenant` for them would be wider by the records whose unit is not in the
    /// tree.)
    async fn covers(&mut self, outer: Grant, inner: Grant, same_user: bool) -> Result<bool, Error> {
        Ok(match (outer.scope, inner.scope) {
            (Scope::Tenant, _) => true,
            (_, Scope::Tenant) => false,
            (Scope::Subtree, Scope::Own) => false,
            (Scope::Subtree, _) if outer.org == inner.org => true,
            (Scope::Subtree, _) => self.within(inner.org, outer.org).await?,
            (Scope::Unit, Scope::Unit) => outer.org == inner.org,
            (Scope::Own, Scope::Own) => same_user && outer.org == inner.org,
            (Scope::Unit | Scope::Own, _) => false,
        })
    }

    async fn within(&mut self, unit: OrgId, branch: OrgId) -> Result<bool, Error> {
        if let Some(known) = self.memo.get(&(unit, branch)) {
            return Ok(*known);
        }
        let within = super::branch::within(
            &crate::db::Raw::of(self.tenant.database().read()),
            self.tenant.id(),
            unit,
            &[branch],
        )
        .await?;
        self.memo.insert((unit, branch), within);
        Ok(within)
    }
}
