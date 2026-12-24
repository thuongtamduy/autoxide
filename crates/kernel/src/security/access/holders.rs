//! [`PermissionHolders`]: who holds a permission at a unit of the organization tree, and who is a member of a unit,
//! for modules that must reach people by permission or by place (notify everyone who approves orders at a branch,
//! tell everyone in a department) without depending on the module that owns roles and memberships (usually `auth`).

use uuid::Uuid;

use super::Permission;
use crate::error::Error;
use crate::pagination::{Page, PageRequest};
use crate::tenancy::{OrgId, TenantContext};

/// Which holders of [`permission`](Self::permission) at [`unit`](Self::unit) a [`PermissionHolders::holders`]
/// call lists. Built with [`HolderQuery::new`]; the default answers exactly "for whom does the permission check
/// at this unit pass".
///
/// - Default (inherited, not below): every account for whom `principal.require_at(&permission,
///   OrgTarget::unowned(unit))` passes (for a permission that is not scoped: `principal.require(&permission)`) —
///   grants held at the unit itself, grants of depth `subtree` held at an ancestor, grants of depth `tenant`
///   anywhere, and the full-access role.
/// - [`not_inherited`](Self::not_inherited): only grants that come from a membership at `unit` itself (any depth).
/// - [`including_below`](Self::including_below): also grants that come from a membership at any unit below `unit`
///   (any depth) — "everyone who holds it somewhere in this branch".
///
/// Depth `own` counts at the unit of its membership (the unit is the target, not a record with an owner): when the
/// answer leads to acting on one record, check that record again with `require_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HolderQuery {
    /// The permission asked about.
    pub permission: Permission,
    /// The unit asked about (the tenant's root for tenant-wide data).
    pub unit: OrgId,
    /// Grants inherited from ancestors (depth `subtree` / `tenant`) count. Default `true`.
    pub inherited: bool,
    /// Grants held at units below `unit` count. Default `false`.
    pub below: bool,
    /// Service accounts are listed too. Default `false`: only people.
    pub service_accounts: bool,
}

impl HolderQuery {
    /// Holders of `permission` at `unit`: exactly those for whom the permission check at that unit passes, people
    /// only.
    pub fn new(permission: impl Into<Permission>, unit: OrgId) -> Self {
        HolderQuery {
            permission: permission.into(),
            unit,
            inherited: true,
            below: false,
            service_accounts: false,
        }
    }

    /// Only grants that come from a membership at the unit itself, not those inherited from its ancestors.
    #[must_use]
    pub fn not_inherited(mut self) -> Self {
        self.inherited = false;
        self
    }

    /// Also grants that come from a membership at any unit below the unit.
    #[must_use]
    pub fn including_below(mut self) -> Self {
        self.below = true;
        self
    }

    /// Lists service accounts too (non-human identities that act only through their own API keys).
    #[must_use]
    pub fn with_service_accounts(mut self) -> Self {
        self.service_accounts = true;
        self
    }
}

/// Which members of [`unit`](Self::unit) a [`PermissionHolders::members`] call lists. Built with
/// [`MemberQuery::new`].
///
/// A member of a unit is an account with at least one membership (a role given at that unit) there, whatever the
/// role grants and whether its grants are in force now (a role waiting for two-step sign-in or an eligible role not
/// activated still places the account in the unit). Grants inherited from ancestors never make a member: someone
/// with a tenant-wide role given at the root is a member of the root only.
///
/// - Default: memberships at `unit` itself.
/// - [`including_below`](Self::including_below): also memberships at any unit below `unit` ("everyone in this
///   branch").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MemberQuery {
    /// The unit asked about (the tenant's root for memberships given at the root).
    pub unit: OrgId,
    /// Memberships at units below `unit` count. Default `false`.
    pub below: bool,
    /// Service accounts are listed too. Default `false`: only people.
    pub service_accounts: bool,
}

impl MemberQuery {
    /// Members of `unit` (memberships at the unit itself), people only.
    pub fn new(unit: OrgId) -> Self {
        MemberQuery { unit, below: false, service_accounts: false }
    }

    /// Also memberships at any unit below the unit.
    #[must_use]
    pub fn including_below(mut self) -> Self {
        self.below = true;
        self
    }

    /// Lists service accounts too.
    #[must_use]
    pub fn with_service_accounts(mut self) -> Self {
        self.service_accounts = true;
        self
    }
}

/// The kind of account of a [`Holder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HolderKind {
    /// A person (a staff account of the tenant).
    Person,
    /// A service account: no sign-in, acts only through its own API keys.
    Service,
}

/// One account that holds the permission (or is a member of the unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Holder {
    /// The account's user id in the tenant asked about.
    pub user_id: Uuid,
    /// Person or service account.
    pub kind: HolderKind,
}

impl Holder {
    /// A holder `user_id` of kind `kind` (for providers and test fakes).
    pub const fn new(user_id: Uuid, kind: HolderKind) -> Self {
        Holder { user_id, kind }
    }
}

/// Which of several units each person reaches: what a [`PermissionHolders::reach`] call asks. Built with
/// [`ReachQuery::holders`] or [`ReachQuery::members`].
///
/// A person reaches a unit when [`PermissionHolders::holders`] (or [`PermissionHolders::members`]) for that unit alone,
/// with the same options, lists them. People only, never service accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReachQuery {
    /// The permission asked about; `None`: membership of the units ([`MemberQuery`]).
    pub permission: Option<Permission>,
    /// The units asked about, without duplicates.
    pub units: Vec<OrgId>,
    /// As [`HolderQuery::inherited`] (unused for members). Default `true`.
    pub inherited: bool,
    /// As [`HolderQuery::below`] / [`MemberQuery::below`], for each unit. Default `false`.
    pub below: bool,
}

impl ReachQuery {
    /// The holders of `permission` at any of `units`.
    pub fn holders(
        permission: impl Into<Permission>,
        units: impl IntoIterator<Item = OrgId>,
    ) -> Self {
        ReachQuery {
            permission: Some(permission.into()),
            units: units.into_iter().collect(),
            inherited: true,
            below: false,
        }
    }

    /// The members of any of `units`.
    pub fn members(units: impl IntoIterator<Item = OrgId>) -> Self {
        ReachQuery {
            permission: None,
            units: units.into_iter().collect(),
            inherited: false,
            below: false,
        }
    }

    /// Only grants that come from a membership at the unit itself, as [`HolderQuery::not_inherited`].
    #[must_use]
    pub fn not_inherited(mut self) -> Self {
        self.inherited = false;
        self
    }

    /// Also grants (memberships) at any unit below each unit, as [`HolderQuery::including_below`].
    #[must_use]
    pub fn including_below(mut self) -> Self {
        self.below = true;
        self
    }
}

/// One person and the units of a [`ReachQuery`] they reach.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reach {
    /// The account's user id in the tenant asked about.
    pub user_id: Uuid,
    /// The units of the query this person reaches, in the order of the query. Empty when they lost their last one
    /// while the page was read.
    pub units: Vec<OrgId>,
}

impl Reach {
    /// `user_id` reaches `units` (for providers and test fakes).
    pub const fn new(user_id: Uuid, units: Vec<OrgId>) -> Self {
        Reach { user_id, units }
    }
}

/// Lists the accounts that hold a permission at a unit ([`holders`](Self::holders)), are members of a unit
/// ([`members`](Self::members)), or reach any of several units ([`reach`](Self::reach)). The module that owns roles and memberships (`auth`)
/// publishes it (`context.provide::<dyn PermissionHolders>(…)`, declared with `Manifest::provides`); a module that
/// uses it declares `Manifest::optional::<dyn PermissionHolders>()` and reads it in `start` with
/// `StartContext::optional` — without a provider nobody can be listed, so the module skips what needs it.
///
/// Contract of every provider:
///
/// - **Same rule as the permission check.** For a permission some enabled module declares, an account is listed if
///   and only if the check described by the [`HolderQuery`] passes for it when it acts on its own outside a request
///   (whether the permission is scoped is read from the declaration, not from the value passed): deny wins, the
///   tenant's guardrail
///   applies, a role requiring two-step sign-in counts only once the account has turned it on, an eligible role
///   only while an activation runs.
/// - **Conditions only known at call time count as met**: the IP range and time window of a membership, and
///   re-authentication (step-up). Whoever acts on the answer for a person (sends, assigns) checks again then.
/// - **Only accounts of `tenant`**: never people who enter it through a delegation from a parent tenant or a
///   platform support grant (they have no account here), never end users (no permissions), never locked or
///   deleted accounts. A tenant that is not serving (suspended, maintenance) is an error, as for a request.
/// - A unit that is not a unit of `tenant` is 404 `org_not_found`. A permission no enabled module declares is
///   held by nobody (no route or tool of the program checks it).
/// - [`members`](Self::members) follows [`MemberQuery`], with the same account rules (only accounts of `tenant`,
///   never end users, locked or deleted accounts; a tenant that is not serving is an error).
/// - [`reach`](Self::reach) answers for many units at once exactly what `holders` / `members` answer for each: same
///   account rules, same errors (one unit that is not a unit of `tenant` fails the call). The number of statements per
///   page is fixed: it grows neither with the units nor with the people.
/// - Pages are keyset pages ordered by user id (`limit`, `cursor`, `order`, optional `total`), read from the
///   latest committed state (someone who just lost the permission is not listed).
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait PermissionHolders: Send + Sync {
    /// One page of the accounts of `tenant` that hold `query.permission` at `query.unit`.
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error>;

    /// One page of the accounts of `tenant` that are members of `query.unit` (see [`MemberQuery`]).
    async fn members(
        &self,
        tenant: &TenantContext,
        query: &MemberQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error>;

    /// One page of the people of `tenant` that reach at least one of `query.units`, each once, with the units they
    /// reach (see [`ReachQuery`]). No units: nobody.
    async fn reach(
        &self,
        tenant: &TenantContext,
        query: &ReachQuery,
        page: &PageRequest,
    ) -> Result<Page<Reach>, Error>;
}
