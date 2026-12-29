//! Permission decision on a record: ONE description of the rule for both uses.
//!
//! A list is filtered with an SQL condition ([`Principal::scope`]); one record is checked with
//! [`Principal::check`] / [`Principal::require_at`]. These two paths used to write the rule twice, so they
//! could disagree: a list showed a record that then returned 403 when opened, or the reverse. Now both read
//! the same [`Reach`] (the part that `permission` allows, derived once from the caller's grants), and the
//! `access_check` test (randomly generated trees, grants and records) proves both paths give the same result
//! on SQLite and Postgres.

use sea_orm::sea_query::{Condition, Expr, ExprTrait as _};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use super::{Grant, Grants, OrgTarget, Permission, Principal, Scope, org_out_of_scope, who_lacks};
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantId, root_of};

/// Outcome of one permission decision on a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Allowed.
    Allow,
    /// No `permission` at any node (403 `permission_denied`).
    Missing,
    /// Has `permission` but the record is outside the scope (403 `org_out_of_scope`; for reads the service
    /// returns 404 so the record's existence is not revealed).
    OutOfScope,
}

/// Units shown to exist in a tenant (`OrgTree::contains`) while checking this caller's permissions, so a request
/// that checks many permissions at the same unit (navigation, work queue, find, summary) looks the unit up
/// once. Shared by the clones of one `Principal`, so it lives for one request or one job run; only "exists" is
/// remembered. Ordinary work never deletes a unit — only moving a tenant's branch out (split / merge of tenants)
/// removes the source tenant's tree, and a request or job running at that moment may still see the moved unit
/// until it ends (an accepted trade-off). Not part of the caller's
/// identity: never compared.
#[derive(Clone, Default)]
pub(super) struct KnownUnits(Arc<Mutex<HashSet<(TenantId, OrgId)>>>);

// Giữ bộ nhớ có hạn cho principal sống lâu (job): quá trần thì không nhớ thêm, chỉ tra lại.
const MAX_KNOWN_UNITS: usize = 256;

impl KnownUnits {
    fn contains(&self, tenant: TenantId, org: OrgId) -> bool {
        // `lock()` chỉ lỗi khi một thread khác panic lúc giữ khoá: khi đó coi như chưa nhớ, tra lại.
        self.0.lock().is_ok_and(|known| known.contains(&(tenant, org)))
    }

    fn remember(&self, tenant: TenantId, org: OrgId) {
        if let Ok(mut known) = self.0.lock()
            && known.len() < MAX_KNOWN_UNITS
        {
            known.insert((tenant, org));
        }
    }
}

// Hai principal giống nhau dù đã nhớ những đơn vị khác nhau: bộ nhớ không phải danh tính.
impl PartialEq for KnownUnits {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for KnownUnits {}

impl std::fmt::Debug for KnownUnits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KnownUnits")
    }
}

/// The part a permission allows: derived from the caller's grants, shared by the SQL condition and the
/// per-record check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reach {
    /// Has depth `tenant`: every node.
    everywhere: bool,
    /// Depth `unit`: exactly these nodes.
    units: Vec<OrgId>,
    /// Depth `subtree`: these nodes and all their descendants.
    subtrees: Vec<OrgId>,
    /// Depth `own`: the caller's own records; a record with no owner behaves like `unit` at these nodes.
    owns: Vec<OrgId>,
    /// Fence of an API key attached to a node: every grant is effective only within this branch.
    fence: Option<OrgId>,
    tenant: TenantId,
    user: Uuid,
    known: KnownUnits,
}

impl Reach {
    /// Whether the part is the whole tenant (depth `tenant`).
    pub(super) fn everywhere(&self) -> bool {
        self.everywhere
    }

    /// SQL condition: the record has its node in the column `org` and its owner in `owner` (if any); the columns
    /// are given as expressions (shared with the `db` layer).
    pub(super) fn condition_on(&self, org: Expr, owner: Option<Expr>) -> Condition {
        let mut condition = Condition::all();
        if !self.everywhere {
            let mut any = Condition::any();
            if !self.subtrees.is_empty() {
                any =
                    any.add(super::branch::condition_on(self.tenant, &self.subtrees, org.clone()));
            }
            let mut units = self.units.clone();
            match owner {
                Some(owner) if !self.owns.is_empty() => any = any.add(owner.eq(self.user)),
                _ => units.extend(self.owns.iter().copied()),
            }
            if !units.is_empty() {
                any = any.add(org.clone().is_in(units.iter().map(OrgId::as_uuid)));
            }
            condition = condition.add(any);
        }
        if let Some(fence) = self.fence {
            condition = condition.add(super::branch::condition_on(self.tenant, &[fence], org));
        }
        condition
    }

    /// Whether record `target` is inside this part. For [`Purpose::Read`] the meaning is exactly the SQL condition
    /// ([`condition_on`](Self::condition_on)); [`Purpose::Write`] narrows depth `own` (see there).
    pub(super) async fn covers<D: crate::db::Executor>(
        &self,
        db: &D,
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<bool, Error> {
        // Loại có cột chủ: chỉ bản ghi của chính người gọi (chủ trống là của không ai — như điều kiện SQL có cột chủ);
        // loại không có khái niệm chủ: `own` như `unit` ở nút của grant.
        let mine = target.has_owner && !self.owns.is_empty() && target.owner == Some(self.user);
        let owned = match (target.has_owner, purpose) {
            (true, Purpose::Read) => mine,
            (true, Purpose::Write) => mine && self.owns.contains(&target.org),
            (false, _) => self.owns.contains(&target.org),
        };
        // `known`: đơn vị đích đã được chứng minh là một nút của khách (nằm trong grant, hay trong nhánh
        // qua bảng closure). Quyền toàn khách, hay `own` theo chủ bản ghi khi đọc, không nói gì về đơn vị — một ID
        // ngẫu nhiên hay của khách khác vẫn qua: khi đó phải tra cây.
        let mut known = self.units.contains(&target.org) || self.owns.contains(&target.org);
        let mut allowed = self.everywhere || owned || self.units.contains(&target.org);
        if !allowed {
            // Ghi bản ghi của mình: đích phải trong nhánh của nút grant `own` — tra cùng một câu với `subtree`.
            let own_branches: &[OrgId] =
                if purpose == Purpose::Write && mine { &self.owns } else { &[] };
            let branches: Vec<OrgId> = self.subtrees.iter().chain(own_branches).copied().collect();
            if !branches.is_empty() {
                allowed = super::branch::within(db, self.tenant, target.org, &branches).await?;
                known = allowed;
            }
        }
        if allowed && let Some(fence) = self.fence {
            allowed = super::branch::within(db, self.tenant, target.org, &[fence]).await?;
            known = allowed;
        }
        if allowed && !known && !self.known.contains(self.tenant, target.org) {
            allowed = OrgTree::contains(db, self.tenant, target.org).await?;
            if allowed {
                self.known.remember(self.tenant, target.org);
            }
        }
        Ok(allowed)
    }

    /// [`covers`](Self::covers) with [`Purpose::Read`] for a page of records at once: the same answer for each, in
    /// the same order, with at most three queries for the whole page (branch, fence, unit exists) instead of up to
    /// three per distinct target.
    //
    // Từng bước y hệt `covers` (đọc: không có nhánh `own`), chỉ khác là mỗi bước tra một lần cho mọi nút còn cần tra.
    // Đổi luật thì sửa cả hai; test `access_check` / `access_many` so hai đường.
    pub(super) async fn covers_read_many<D: crate::db::Executor>(
        &self,
        db: &D,
        targets: &[OrgTarget],
    ) -> Result<Vec<bool>, Error> {
        // (được phép, đã biết nút là của khách) — phần không cần database.
        let mut states: Vec<(bool, bool)> = targets
            .iter()
            .map(|target| {
                let mine =
                    target.has_owner && !self.owns.is_empty() && target.owner == Some(self.user);
                let owned = if target.has_owner { mine } else { self.owns.contains(&target.org) };
                let known = self.units.contains(&target.org) || self.owns.contains(&target.org);
                (self.everywhere || owned || self.units.contains(&target.org), known)
            })
            .collect();
        let pending = |states: &[(bool, bool)], wanted: &dyn Fn((bool, bool)) -> bool| {
            let mut orgs: Vec<OrgId> = targets
                .iter()
                .zip(states)
                .filter(|(_, state)| wanted(**state))
                .map(|(target, _)| target.org)
                .collect();
            orgs.sort_unstable_by_key(OrgId::as_uuid);
            orgs.dedup();
            orgs
        };
        if !self.subtrees.is_empty() {
            let asked = pending(&states, &|(allowed, _)| !allowed);
            let inside =
                super::branch::within_many(db, self.tenant, &asked, &self.subtrees).await?;
            for (target, state) in targets.iter().zip(states.iter_mut()) {
                if !state.0 {
                    *state = (inside.contains(&target.org), inside.contains(&target.org));
                }
            }
        }
        if let Some(fence) = self.fence {
            let asked = pending(&states, &|(allowed, _)| allowed);
            let inside = super::branch::within_many(db, self.tenant, &asked, &[fence]).await?;
            for (target, state) in targets.iter().zip(states.iter_mut()) {
                if state.0 {
                    *state = (inside.contains(&target.org), inside.contains(&target.org));
                }
            }
        }
        // Đúng điều kiện của `covers` cho TỪNG bản ghi (hai bản ghi cùng nút có thể khác nhau ở bước trước).
        let needs: Vec<bool> = targets
            .iter()
            .zip(&states)
            .map(|(target, (allowed, known))| {
                *allowed && !*known && !self.known.contains(self.tenant, target.org)
            })
            .collect();
        let mut asked: Vec<OrgId> = targets
            .iter()
            .zip(&needs)
            .filter(|(_, need)| **need)
            .map(|(target, _)| target.org)
            .collect();
        asked.sort_unstable_by_key(OrgId::as_uuid);
        asked.dedup();
        if !asked.is_empty() {
            let found = super::branch::existing_many(db, self.tenant, &asked).await?;
            for org in &found {
                self.known.remember(self.tenant, *org);
            }
            for ((target, state), need) in targets.iter().zip(states.iter_mut()).zip(needs) {
                if need {
                    state.0 = found.contains(&target.org);
                }
            }
        }
        Ok(states.into_iter().map(|(allowed, _)| allowed).collect())
    }
}

/// What a per-record check is for. The two differ only at depth `own`: READING reaches the caller's own records
/// wherever they sit (the list condition says the same), while WRITING (create, move, change, delete) a record of
/// the caller's own needs the target unit inside the branch of the `own` grant — otherwise `own` at one unit would
/// let its holder put records at any unit of the tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Read,
    Write,
}

impl Principal {
    /// The part `permission` allows; `None` when there is no grant.
    pub(super) fn reach(&self, permission: &Permission) -> Option<Reach> {
        let grants = self.role_grants(permission);
        if grants.is_empty() {
            return None;
        }
        let pick = |scope: Scope| -> Vec<OrgId> {
            grants.iter().filter(|grant| grant.scope == scope).map(|grant| grant.org).collect()
        };
        Some(Reach {
            everywhere: grants.iter().any(|grant| grant.scope == Scope::Tenant),
            units: pick(Scope::Unit),
            subtrees: pick(Scope::Subtree),
            owns: pick(Scope::Own),
            fence: self.fence(),
            tenant: self.tenant_id(),
            user: self.user_id(),
            known: self.known_units.clone(),
        })
    }

    /// [`reach`](Self::reach) for a list: the refusal when there is no grant, or the permission needs a recent sign-in.
    pub(super) fn reach_or_refuse(&self, permission: &Permission) -> Result<Reach, Error> {
        let reach = self.reach(permission).ok_or_else(|| self.refuse(permission))?;
        self.fresh_for(permission)?;
        Ok(reach)
    }

    /// The single decision function for READING one record: whether the caller may use `permission` on `target`.
    /// [`require_at`](Self::require_at) turns the result into an error; lists use
    /// [`scope`](Self::scope), generated from the same rule. A write narrows depth `own` further
    /// ([`require_write_at`](Self::require_write_at)).
    pub async fn check<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        target: OrgTarget,
    ) -> Result<Decision, Error> {
        self.decide(db, permission.as_ref(), target, Purpose::Read).await
    }

    /// [`check`](Self::check) for WRITING the record (depth `own` only inside the branch of its unit), without the
    /// `org_frozen` check of [`require_write_at`](Self::require_write_at): for the kernel's own decisions that are a
    /// write on the record without writing it here (who may manage its shares).
    pub(crate) async fn check_write<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        target: OrgTarget,
    ) -> Result<Decision, Error> {
        self.decide(db, permission, target, Purpose::Write).await
    }

    // Một hàm quyết định cho cả đọc và ghi; `purpose` chỉ khác ở độ sâu `own` (`Reach::covers`).
    async fn decide<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<Decision, Error> {
        let db = &crate::db::Via::of(db);
        let Some(reach) = self.reach(permission) else { return Ok(Decision::Missing) };
        self.fresh_for(permission)?;
        // Key chỉ bản ghi đã chọn trên đường không xét chia sẻ: đóng (bản ghi chọn được kiểm ở `check_on`).
        if self.fenced_out(permission) {
            return Ok(Decision::OutOfScope);
        }
        Ok(if reach.covers(db, target, purpose).await? {
            Decision::Allow
        } else {
            Decision::OutOfScope
        })
    }

    /// The SQL condition that restricts a list to the part `permission` allows, on columns given as
    /// expressions (for the kernel's own statements that do not go through a `Record`, like the sync log).
    /// `Condition::all()` (no restriction) when depth `tenant` is held and there is no fence; `Condition::any()`
    /// (no row) when a fence rules the permission out; the error `permission_denied` when there is no grant.
    pub(crate) fn scope_condition_on(
        &self,
        permission: &Permission,
        org: Expr,
        owner: Option<Expr>,
    ) -> Result<Condition, Error> {
        let reach = self.ask(|who| who.reach_or_refuse(permission))?;
        if self.fenced_out(permission) {
            // Nhóm "một trong" rỗng: không dòng nào khớp.
            return Ok(Condition::any());
        }
        Ok(reach.condition_on(org, owner))
    }

    /// The rows of `R` that `permission` lets the caller see (a list filter; [`check`](Self::check) gives the same
    /// answer for one record), by node column `org` and (optionally) owner column `owner`.
    pub fn scope<R, T, U, P: AsRef<Permission> + ?Sized>(
        &self,
        permission: &P,
        org: crate::db::Col<R, T>,
        owner: Option<crate::db::Col<R, U>>,
    ) -> Result<crate::db::Cond<R>, Error>
    where
        R: crate::db::Record,
        T: crate::db::DbValue,
        U: crate::db::DbValue,
    {
        let permission = permission.as_ref();
        let reach = self.ask(|who| who.reach_or_refuse(permission))?;
        if self.fenced_out(permission) {
            return Ok(crate::db::Cond::any());
        }
        let condition = reach.condition_on(org.sq(), owner.map(crate::db::Col::sq));
        Ok(crate::db::Cond::from_condition(condition))
    }

    /// Checks `permission` for READING a record: missing permission -> `permission_denied`; outside the scope ->
    /// `org_out_of_scope` (the service usually returns 404 instead, so the record's existence is not revealed).
    /// Depth `own` reaches the caller's own records at any unit, as the list does. A command that writes (create,
    /// move, change, delete) checks with [`require_write_at`](Self::require_write_at).
    pub async fn require_at<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        target: OrgTarget,
    ) -> Result<(), Error> {
        self.require_for(db, permission.as_ref(), target, Purpose::Read).await
    }

    /// Checks `permission` for WRITING a record — the record changed or deleted, or the target unit of a create /
    /// move command: like [`require_at`](Self::require_at), except that depth `own` reaches the caller's own
    /// records only inside the branch of the unit where it is held (otherwise `org_out_of_scope`), plus: the target
    /// unit and all its ancestors must be active (otherwise `org_frozen`). Call it INSIDE the module's write
    /// transaction.
    pub async fn require_write_at<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        transaction: &D,
        permission: &P,
        target: OrgTarget,
    ) -> Result<(), Error> {
        let permission = permission.as_ref();
        let transaction = &crate::db::Via::of(transaction);
        self.require_for(transaction, permission, target, Purpose::Write).await?;
        OrgTree::ensure_writable(transaction, self.tenant_id(), target.org).await
    }

    /// [`require_write_at`](Self::require_write_at) on a connection without a write transaction and without
    /// locking (as [`OrgTree::ensure_writable_unlocked`]): the early check of a write before the expensive part
    /// (an upload, a call to a provider), or the only check of a write whose transaction runs in code that has
    /// no `Principal` (shared with a job). A read connection may be a replica that lags behind, so where the
    /// service opens the write transaction itself it checks again with `require_write_at` inside it.
    pub async fn require_write_at_unlocked<
        D: crate::db::Executor,
        P: AsRef<Permission> + ?Sized,
    >(
        &self,
        db: &D,
        permission: &P,
        target: OrgTarget,
    ) -> Result<(), Error> {
        let permission = permission.as_ref();
        let db = &crate::db::Via::of(db);
        self.require_for(db, permission, target, Purpose::Write).await?;
        OrgTree::ensure_writable_unlocked(db, self.tenant_id(), target.org).await
    }

    async fn require_for<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<(), Error> {
        let Err(refused) = self.require_alone(db, permission, target, purpose).await else {
            return Ok(());
        };
        let Some(alone) = self.alone() else { return Err(refused) };
        Err(who_lacks(refused, alone.require_alone(db, permission, target, purpose).await))
    }

    // `require_for` cho riêng principal này, không hỏi ai đứng sau nó.
    async fn require_alone<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<(), Error> {
        match self.decide(db, permission, target, purpose).await? {
            Decision::Allow => Ok(()),
            Decision::Missing => Err(self.refuse(permission)),
            Decision::OutOfScope => Err(org_out_of_scope(target.org, permission)),
        }
    }

    /// Checks that the caller holds `permission` at the tenant's root node: a grant held through the
    /// membership of the root (or every permission), and no fence below the root. For data of the whole
    /// tenant that has no node (tenant settings): a permission that is not `scoped` held through a
    /// branch membership counts across the tenant for records, but must not change what the whole
    /// tenant shares. Missing -> `permission_denied`; held only below the root -> `org_out_of_scope`.
    pub fn require_at_root<P: AsRef<Permission> + ?Sized>(
        &self,
        permission: &P,
    ) -> Result<(), Error> {
        let permission = permission.as_ref();
        self.ask(|who| {
            who.require(permission)?;
            if who.holds_at_root(permission.name()) {
                Ok(())
            } else {
                Err(org_out_of_scope(root_of(who.tenant_id()), permission))
            }
        })
    }

    /// Whether [`require_at_root`](Self::require_at_root) lets the caller pass for `permission`.
    pub(crate) fn holds_at_root(&self, permission: &str) -> bool {
        self.at_root(permission) && self.fence().is_none()
    }

    /// Like [`holds_at_root`](Self::holds_at_root), whatever the fence.
    pub(super) fn at_root(&self, permission: &str) -> bool {
        // Grant của permission không `scoped` ở nút nhánh vẫn có độ sâu `tenant`, nên
        // phải xem nút của grant gốc (`grant_map`), không xem `grants()` (đã mở rộng ra cả khách).
        match &self.grants {
            Grants::All => true,
            Grants::Only(map) => {
                !self.off_root.contains(permission)
                    && map
                        .get(permission)
                        .is_some_and(|grants| grants.iter().any(|grant| self.is_root(grant.org)))
            }
        }
    }

    /// Whether a grant at `org` is one at the tenant's root node.
    fn is_root(&self, org: OrgId) -> bool {
        // Nhân sự nền tảng vào khách bằng `kernel.tenants.operate` giữ grant ở nút gốc của khách nền
        // tảng (`operating`); uỷ quyền và hỗ trợ dựng grant ở nút của khách đích — không trùng gốc nhà.
        // Grant ở gốc khách mặc định của `Principal::new` đã được `in_tenant` dời sang gốc của khách đang vào, nên chỉ
        // so với gốc của chính khách.
        org == root_of(self.tenant_id()) || self.operator_from().map(root_of) == Some(org)
    }
}

impl Principal {
    // Phần của `in_tenant`: grant (và rào) ở nút gốc của khách cũ dời sang nút gốc của `tenant` — grant ở gốc khách
    // nghĩa là "cả khách", không bao giờ là một nhánh của khách khác. Nhân sự nền tảng vào khách (`operating`) giữ
    // grant ở gốc khách nhà.
    pub(super) fn move_root_grants(&mut self, tenant: TenantId) {
        let (old, new) = (root_of(self.tenant), root_of(tenant));
        if self.operator_from.is_some() || old == new {
            return;
        }
        // `Arc` của bản đồ grant có thể dùng chung với bản sao khác của principal: dựng bản đồ mới thay vì sửa tại
        // chỗ, và chỉ khi có grant ở gốc cũ.
        if let Grants::Only(map) = &self.grants
            && map.values().flatten().any(|grant| grant.org == old)
        {
            let moved = map
                .iter()
                .map(|(name, list)| {
                    let mut grants: Vec<Grant> = Vec::with_capacity(list.len());
                    for grant in list {
                        let grant =
                            if grant.org == old { Grant::new(new, grant.scope) } else { *grant };
                        if !grants.contains(&grant) {
                            grants.push(grant);
                        }
                    }
                    (name.clone(), grants)
                })
                .collect();
            self.grants = Grants::Only(Arc::new(moved));
        }
        if self.fence == Some(old) {
            self.fence = Some(new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::ScopedPermission;

    const MANAGE: Permission = Permission::new("kernel.settings.manage", "Manage settings.");

    fn tenant(n: u128) -> TenantId {
        TenantId::from_uuid(Uuid::from_u128(n))
    }

    #[test]
    fn grant_o_goc_khach_mac_dinh_doi_sang_goc_khach_moi() {
        let entered =
            Principal::new(Uuid::from_u128(1), [MANAGE.name.to_owned()]).in_tenant(tenant(7));
        assert!(entered.require_at_root(&MANAGE).is_ok());
        let grants = &entered.grant_map().unwrap()[MANAGE.name];
        assert_eq!(grants, &vec![Grant::new(root_of(tenant(7)), Scope::Tenant)]);
        // Đổi khách lần nữa: grant theo gốc, không ở lại gốc cũ.
        let again = entered.in_tenant(tenant(8));
        assert_eq!(
            again.grant_map().unwrap()[MANAGE.name],
            vec![Grant::new(root_of(tenant(8)), Scope::Tenant)]
        );
        assert!(again.require_at_root(&MANAGE).is_ok());
    }

    #[test]
    fn grant_o_nhanh_khong_tinh_la_goc() {
        let branch = OrgId::from_uuid(Uuid::from_u128(0xB));
        let member = Principal::with_grants(
            Uuid::from_u128(1),
            [(MANAGE.name.to_owned(), Grant::new(branch, Scope::Tenant))],
        )
        .in_tenant(tenant(7));
        let refused = member.require_at_root(&MANAGE).unwrap_err();
        assert_eq!(refused.code(), "org_out_of_scope");
        assert_eq!(
            member.grant_map().unwrap()[MANAGE.name],
            vec![Grant::new(branch, Scope::Tenant)]
        );
    }

    #[test]
    fn nhan_su_vao_khach_giu_grant_o_goc_khach_nha() {
        let staff = Principal::new(Uuid::from_u128(1), [MANAGE.name.to_owned()])
            .in_tenant(tenant(9))
            .operating(tenant(7));
        assert!(staff.require_at_root(&MANAGE).is_ok(), "gốc khách nhà của nhân sự");
        // `in_tenant` sau `operating` không dời grant của nhân sự sang khách đích.
        let kept = staff.in_tenant(tenant(7));
        assert_eq!(
            kept.grant_map().unwrap()[MANAGE.name],
            vec![Grant::new(root_of(tenant(9)), Scope::Tenant)]
        );
    }

    #[test]
    fn ly_do_ngoai_rao_chi_khi_khong_bi_role_cam() {
        const READ: Permission = Permission::new("notes.read", "Read notes.");
        const WRITE: Permission = Permission::new("notes.write", "Write notes.");
        let catalog =
            super::super::PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let allowed: std::collections::BTreeSet<String> = [READ.name.to_owned()].into();
        let admin = Principal::with_all_permissions(Uuid::from_u128(1))
            .in_tenant(tenant(7))
            .within(Some(&allowed), &catalog);
        assert!(admin.outside_guardrail(WRITE.name));
        assert!(!admin.outside_guardrail(READ.name));
        // Role cấm thắng: lý do là `denied_by_role`, không phải ngoài rào.
        let banned = Principal::with_all_permissions(Uuid::from_u128(1))
            .in_tenant(tenant(7))
            .without([WRITE.name.to_owned()], &catalog)
            .within(Some(&allowed), &catalog);
        assert!(banned.is_denied(WRITE.name));
        assert!(!banned.outside_guardrail(WRITE.name));
    }

    #[test]
    fn quyen_cho_mfa_bao_loi_rieng_cam_va_rao_van_thang() {
        const READ: Permission = Permission::new("notes.read", "Read notes.");
        const WRITE: Permission = Permission::new("notes.write", "Write notes.");
        let catalog =
            super::super::PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let waiting = Principal::new(Uuid::from_u128(1), [READ.name.to_owned()])
            .in_tenant(tenant(7))
            .awaiting_mfa([READ.name.to_owned(), WRITE.name.to_owned()]);
        // Có quyền từ role khác: chờ MFA không lấy mất.
        assert!(waiting.require(&READ).is_ok());
        let error = waiting.require(&WRITE).unwrap_err();
        assert_eq!(error.code(), "mfa_enrollment_required");
        assert!(!waiting.is_denied(WRITE.name), "chờ MFA không phải lệnh cấm");
        // Role cấm thắng: bật MFA cũng không mở được, nên vẫn là `permission_denied`.
        let banned = Principal::new(Uuid::from_u128(1), Vec::<String>::new())
            .in_tenant(tenant(7))
            .without([WRITE.name.to_owned()], &catalog)
            .awaiting_mfa([WRITE.name.to_owned()]);
        assert_eq!(banned.require(&WRITE).unwrap_err().code(), "permission_denied");
        let fenced = waiting.within(Some(&[READ.name.to_owned()].into()), &catalog);
        assert_eq!(fenced.require(&WRITE).unwrap_err().code(), "permission_denied");
    }

    #[test]
    fn quyen_cho_mfa_qua_key_va_gate() {
        const READ: Permission = Permission::new("notes.read", "Read notes.");
        const WRITE: Permission = Permission::new("notes.write", "Write notes.");
        let waiting = Principal::new(Uuid::from_u128(1), Vec::<String>::new())
            .in_tenant(tenant(7))
            .awaiting_mfa([READ.name.to_owned(), WRITE.name.to_owned()]);
        // Lớp kiểm trước handler (REST, tên permission) cũng nói phải bật MFA.
        let named = waiting.require_any_named(&[WRITE.name.to_owned()]).unwrap_err();
        assert_eq!(named.code(), "mfa_enrollment_required");
        // API key chỉ liệt kê `notes.read`: `notes.write` thì bật MFA cũng không mở được.
        let key = waiting.clone().only([READ.name]);
        assert_eq!(key.require(&READ).unwrap_err().code(), "mfa_enrollment_required");
        assert_eq!(key.require(&WRITE).unwrap_err().code(), "permission_denied");
        // Job không mang ghi chú chờ MFA (khôi phục thì không thành `denied_by_role`).
        let restored = waiting.snapshot().restore();
        assert!(!restored.is_denied(WRITE.name));
    }

    // Bộ nhớ đơn vị đã thấy: nhớ tới trần rồi thôi, không phải danh tính.
    #[test]
    fn bo_nho_don_vi_co_tran() {
        let known = KnownUnits::default();
        let unit = |n: u128| OrgId::from_uuid(Uuid::from_u128(n));
        assert!(!known.contains(tenant(1), unit(1)));
        known.remember(tenant(1), unit(1));
        assert!(known.contains(tenant(1), unit(1)));
        assert!(!known.contains(tenant(2), unit(1)), "theo khách");
        for n in 2..=MAX_KNOWN_UNITS as u128 {
            known.remember(tenant(1), unit(n));
        }
        assert!(known.contains(tenant(1), unit(MAX_KNOWN_UNITS as u128)));
        known.remember(tenant(1), unit(10_000));
        assert!(!known.contains(tenant(1), unit(10_000)), "quá trần không nhớ thêm");
        assert_eq!(known, KnownUnits::default());
        assert_eq!(format!("{known:?}"), "KnownUnits");
    }

    const SCOPED: Permission = ScopedPermission::new("notes.read", "Read notes.").permission();

    fn org(n: u128) -> OrgId {
        OrgId::from_uuid(Uuid::from_u128(0x0A00 + n))
    }

    fn holding(grants: &[(OrgId, Scope)]) -> Principal {
        Principal::with_grants(
            Uuid::from_u128(1),
            grants.iter().map(|(org, scope)| (SCOPED.name.to_owned(), Grant::new(*org, *scope))),
        )
        .in_tenant(tenant(7))
    }

    #[test]
    fn phan_quyen_cho_phep_chia_theo_do_sau() {
        assert!(holding(&[]).reach(&SCOPED).is_none());
        let reach = holding(&[
            (org(1), Scope::Unit),
            (org(2), Scope::Subtree),
            (org(3), Scope::Own),
            (org(4), Scope::Unit),
        ])
        .with_fence(org(9))
        .reach(&SCOPED)
        .unwrap();
        assert!(!reach.everywhere());
        assert_eq!(reach.units, [org(1), org(4)]);
        assert_eq!(reach.subtrees, [org(2)]);
        assert_eq!(reach.owns, [org(3)]);
        assert_eq!(reach.fence, Some(org(9)));
        assert_eq!(reach.tenant, tenant(7));
        assert_eq!(reach.user, Uuid::from_u128(1));
        let whole =
            holding(&[(org(1), Scope::Unit), (org(2), Scope::Tenant)]).reach(&SCOPED).unwrap();
        assert!(whole.everywhere());
        assert_eq!(whole.units, [org(1)]);
    }

    // Điều kiện SQL của danh sách, in ra để so (SQLite; Postgres dùng cùng cây điều kiện).
    fn sql(principal: &Principal, owner: bool) -> String {
        use sea_orm::sea_query::{Alias, Query, SqliteQueryBuilder};
        let condition = principal.reach(&SCOPED).unwrap().condition_on(
            Expr::col(Alias::new("org_id")),
            owner.then(|| Expr::col(Alias::new("owner_id"))),
        );
        Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("t"))
            .cond_where(condition)
            .to_string(SqliteQueryBuilder)
    }

    #[test]
    fn dieu_kien_danh_sach_theo_tung_do_sau() {
        let whole = holding(&[(org(1), Scope::Tenant)]);
        assert_eq!(sql(&whole, true), r#"SELECT "id" FROM "t" WHERE TRUE"#);
        let fenced = sql(&whole.with_fence(org(9)), true);
        assert!(fenced.contains("kernel_org_closure"), "{fenced}");
        assert!(fenced.contains(&org(9).as_uuid().to_string()), "{fenced}");

        let unit = sql(&holding(&[(org(1), Scope::Unit)]), true);
        assert!(unit.contains(&format!("\"org_id\" IN ('{}')", org(1).as_uuid())), "{unit}");
        assert!(!unit.contains("kernel_org_closure") && !unit.contains("owner_id"), "{unit}");

        let branch = sql(&holding(&[(org(2), Scope::Subtree)]), true);
        assert!(
            branch.contains("kernel_org_closure") && !branch.contains("\"org_id\" IN ('"),
            "{branch}"
        );

        // `own` theo cột chủ bản ghi; bảng không có cột chủ thì như `unit` ở các nút đó.
        let own = holding(&[(org(3), Scope::Own)]);
        let by_owner = sql(&own, true);
        assert!(
            by_owner.contains(&format!("\"owner_id\" = '{}'", Uuid::from_u128(1))),
            "{by_owner}"
        );
        assert!(!by_owner.contains("org_id"), "{by_owner}");
        let no_owner = sql(&own, false);
        assert!(
            no_owner.contains(&format!("\"org_id\" IN ('{}')", org(3).as_uuid())),
            "{no_owner}"
        );
        // Không có `own`: cột chủ không được xét.
        assert!(!sql(&holding(&[(org(1), Scope::Unit)]), true).contains("owner_id"));
    }
}
