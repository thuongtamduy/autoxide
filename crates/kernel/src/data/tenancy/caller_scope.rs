//! What the kernel hands to the code of a module that answers for the caller without a handler of its own (global
//! search, overview figures): who asks, with which permission, in which units, and the row filter that follows.

use super::{OrgId, OrgTree, TenantContext, root_of};
use crate::access::{Permission, Principal};
use crate::data::db::value::UuidKey;
use crate::db::{Col, Cond, DbValue, Record};
use crate::error::Error;

/// Which units of the organization tree the caller asked about. It never widens what the caller may see: the filter of
/// [`CallerScope::filter`] always applies their permission too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnitScope {
    /// Every unit the caller may see (the default).
    #[default]
    Accessible,
    /// Exactly this unit.
    Unit(OrgId),
    /// This unit and every unit below it.
    Subtree(OrgId),
}

/// The caller of a [`FinderSource`](crate::find::FinderSource) or a [`FigureSource`](crate::figures::FigureSource),
/// limited to the permission the source declares and the units asked about.
///
/// Filter every query with [`filter`](Self::filter). The kernel checked that the caller holds the permission
/// *somewhere*, not which rows it reaches.
//
// Trường riêng tư: thêm thông tin về sau không phá module; và nguồn không đổi được permission đã kiểm.
#[derive(Debug, Clone, Copy)]
pub struct CallerScope<'a> {
    tenant: &'a TenantContext,
    principal: &'a Principal,
    permission: Permission,
    units: UnitScope,
}

impl<'a> CallerScope<'a> {
    /// `principal` acting in `tenant` with `permission`, asking about `units`. The kernel builds it for a source; a
    /// module builds one to call its own source in a test.
    pub fn new(
        tenant: &'a TenantContext,
        principal: &'a Principal,
        permission: impl Into<Permission>,
        units: UnitScope,
    ) -> Self {
        CallerScope { tenant, principal, permission: permission.into(), units }
    }

    /// The tenant: query through `scope.tenant().db().read()`.
    pub fn tenant(&self) -> &'a TenantContext {
        self.tenant
    }

    pub fn principal(&self) -> &'a Principal {
        self.principal
    }

    /// The units asked about ([`filter`](Self::filter) already applies them).
    pub fn units(&self) -> UnitScope {
        self.units
    }

    /// The rows the caller may see with the permission of the source ([`Principal::scope`]) that are also in the units
    /// asked about. `org` is the unit column. Give `owner` when the record has an owner column: a grant of depth `own`
    /// then reaches only the caller's own rows, otherwise it reaches the whole unit.
    pub fn filter<R: Record, K: UuidKey, U: DbValue>(
        &self,
        org: Col<R, K>,
        owner: Option<Col<R, U>>,
    ) -> Result<Cond<R>, Error> {
        let allowed = self.principal.scope(&self.permission, org, owner)?;
        Ok(Cond::all().with(allowed).with(self.within(org)))
    }

    /// Only the "units asked about" half of [`filter`](Self::filter), for a source that applies the permission another
    /// way (records that can be shared). Alone it checks no permission.
    pub fn within<R: Record, K: UuidKey>(&self, org: Col<R, K>) -> Cond<R> {
        match self.units {
            UnitScope::Accessible => Cond::all(),
            // Nhánh của nút gốc là cả khách, kể cả khi khách chưa dựng cây (bảng closure chưa có dòng của gốc).
            UnitScope::Subtree(unit) if unit == root_of(self.tenant.id()) => Cond::all(),
            UnitScope::Unit(unit) => org.eq(K::from_uuid(unit.as_uuid())),
            UnitScope::Subtree(unit) => OrgTree::subtree(self.tenant, &[unit], org),
        }
    }
}
