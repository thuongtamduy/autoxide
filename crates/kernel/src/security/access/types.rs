//! Permission declarations and the values a permission check works with (depth, grant, target, realm, actor
//! kind, access path, risk).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::tenancy::OrgId;

/// A permission declared by a module.
///
/// ```
/// use autoxide_kernel::access::Permission;
///
/// pub const NOTES_WRITE: Permission =
///     Permission::new("notes.write", "Create, change and delete notes.");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    pub(super) name: &'static str,
    pub(super) description: &'static str,
    pub(super) risk: Risk,
    /// Applies to data that has `org_id` (step 34): a role can grant it with a depth narrower than `tenant`.
    pub(super) scoped: bool,
}

// Độ sâu của một quyền trong cây tổ chức (bước 34, như "access level" của Dynamics 365). Thứ tự
// khai báo là thứ tự rộng dần: `own < unit < subtree < tenant`. Với membership tại nút N: `own` —
// bản ghi mình sở hữu; `unit` — bản ghi của đúng nút N; `subtree` — bản ghi của N và mọi nút dưới
// N; `tenant` — mọi bản ghi của khách.
/// How far a permission reaches in the organization tree, from the unit of the membership:
/// `own` (records the person owns), `unit` (that unit), `subtree` (that unit and every unit below
/// it), `tenant` (the whole tenant).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Only records the person owns.
    Own,
    /// Records of the unit of the membership.
    Unit,
    /// Records of the unit of the membership and of every unit below it.
    Subtree,
    /// Every record of the tenant.
    Tenant,
}

impl Scope {
    /// Stable name in the API and database: `own`, `unit`, `subtree`, `tenant`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Scope::Own => "own",
            Scope::Unit => "unit",
            Scope::Subtree => "subtree",
            Scope::Tenant => "tenant",
        }
    }

    /// Reads from the stable name; an unknown name → `None`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "own" => Some(Scope::Own),
            "unit" => Some(Scope::Unit),
            "subtree" => Some(Scope::Subtree),
            "tenant" => Some(Scope::Tenant),
            _ => None,
        }
    }
}

/// A concrete permission: at node `org`, depth `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Grant {
    pub org: OrgId,
    pub scope: Scope,
}

impl Grant {
    pub const fn new(org: OrgId, scope: Scope) -> Self {
        Grant { org, scope }
    }
}

/// Target of a permission check on a record: the node that owns the record and its owner.
///
/// Say which kind of record it is: [`owned`](Self::owned) for a kind that has an owner column (depth `own` reaches
/// only the caller's own records; a record whose owner is empty belongs to nobody, so `own` does not reach it — the
/// same as a list filtered by [`Principal::scope`](super::Principal::scope) with the owner column), and
/// [`unowned`](Self::unowned) for a kind without the notion of an owner (depth `own` acts like `unit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrgTarget {
    pub org: OrgId,
    pub owner: Option<Uuid>,
    /// The kind has an owner column ([`owned`](Self::owned)): an empty owner is nobody's record.
    pub(super) has_owner: bool,
}

impl OrgTarget {
    /// A record of a kind with an owner column; `owner` is `None` when nobody owns it.
    pub const fn owned(org: OrgId, owner: Option<Uuid>) -> Self {
        OrgTarget { org, owner, has_owner: true }
    }

    /// A record of a kind without the notion of an owner (depth `own` acts like `unit`).
    pub const fn unowned(org: OrgId) -> Self {
        OrgTarget { org, owner: None, has_owner: false }
    }

    /// The older form, kept while modules move to [`owned`](Self::owned) / [`unowned`](Self::unowned): `Some`
    /// is [`owned`](Self::owned); `None` is [`unowned`](Self::unowned) — which wrongly lets depth `own` reach a
    /// record of an owned kind whose owner is empty.
    pub const fn new(org: OrgId, owner: Option<Uuid>) -> Self {
        OrgTarget { org, owner, has_owner: owner.is_some() }
    }
}

// Loại tài khoản (bước 34): nhân sự (`staff`) có permission; người dùng cuối (`end_user`) là tài
// khoản của một khách, không có permission nào (mô hình B2B2C: khách phục vụ người dùng của chính họ).
/// The kind of account: `staff` (has the permissions of their roles) or `end_user` (an account of
/// one tenant's own users, without permissions).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Realm {
    /// Staff of a tenant: has the permissions of their roles.
    #[default]
    Staff,
    /// An end-user account of one tenant: signs in, has no permission.
    EndUser,
}

/// Kind of actor (step 51 P12): written to the audit (`actor_kind`), used to require approval of risky
/// commands when an agent calls. A signed-in user is `Human` (the value `user` in the audit, kept as before).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// A person (signed in, or through an API key of kind `human`).
    #[default]
    Human,
    /// An AI agent, through an API key of kind `agent`.
    Agent,
    /// Another program, through an API key of kind `service`.
    Service,
    /// The program itself (jobs, CLI).
    System,
    /// Platform staff inside the tenant through a support grant.
    Support,
    /// An installed app.
    App,
    /// Provisioning through SCIM.
    Scim,
}

impl ActorKind {
    /// Value of the `actor_kind` column of events / audit. `Human` is `user` (the value that existed before step 51).
    pub const fn as_str(self) -> &'static str {
        match self {
            ActorKind::Human => "user",
            ActorKind::Agent => "agent",
            ActorKind::Service => "service",
            ActorKind::System => "system",
            ActorKind::Support => "support",
            ActorKind::App => "app",
            ActorKind::Scim => "scim",
        }
    }

    /// Inverse of [`as_str`](Self::as_str); `human` is also `Human`.
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "user" | "human" => ActorKind::Human,
            "agent" => ActorKind::Agent,
            "service" => ActorKind::Service,
            "system" => ActorKind::System,
            "support" => ActorKind::Support,
            "app" => ActorKind::App,
            "scim" => ActorKind::Scim,
            _ => return None,
        })
    }
}

/// The route by which the caller enters the current tenant (step 34): direct membership, delegation from the
/// parent tenant, or a support access grant of platform staff. Recorded in events (`Actor::access`) so the
/// audit can see it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AccessPath {
    #[default]
    Direct,
    /// Through the delegation with this ID.
    Delegation(Uuid),
    /// Through the support access grant with this ID.
    Support(Uuid),
    /// Action of an automation rule (step 58), in the run with this ID: the rule runs with the permissions of
    /// its creator, and the events it produces carry the run so the `automations` module can prevent loops
    /// between rules.
    Automation(Uuid),
    /// An OAuth client acting for the user through the grant with this ID (step 71 G4). Only in events
    /// (`Actor::access`): the caller itself entered the tenant directly.
    OAuthGrant(Uuid),
}

impl AccessPath {
    /// Stable name: `direct`, `delegation`, `support`, `automation`, `oauth_grant`.
    pub const fn as_str(self) -> &'static str {
        match self {
            AccessPath::Direct => "direct",
            AccessPath::Delegation(_) => "delegation",
            AccessPath::Support(_) => "support",
            AccessPath::Automation(_) => "automation",
            AccessPath::OAuthGrant(_) => "oauth_grant",
        }
    }

    /// ID of the delegation / support grant; `None` when direct.
    pub const fn id(self) -> Option<Uuid> {
        match self {
            AccessPath::Direct => None,
            AccessPath::Delegation(id)
            | AccessPath::Support(id)
            | AccessPath::Automation(id)
            | AccessPath::OAuthGrant(id) => Some(id),
        }
    }
}

/// Risk level of a permission, machine-readable (spec 54 P1): the UI and AI agents know in advance
/// which actions are read-only and which need care; a read-only MCP tool may only require a permission of
/// level [`Risk::Read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Risk {
    /// View only.
    Read,
    /// Create, edit.
    Write,
    /// Delete or overwrite irrecoverably.
    Destructive,
    /// View or export other people's personal data.
    SensitiveData,
    /// Touches money.
    Money,
}

impl Risk {
    /// Stable name in the API: `read`, `write`, `destructive`, `sensitive_data`, `money`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Risk::Read => "read",
            Risk::Write => "write",
            Risk::Destructive => "destructive",
            Risk::SensitiveData => "sensitive_data",
            Risk::Money => "money",
        }
    }
}

/// Risk level from the name: `….read` is [`Risk::Read`], anything else [`Risk::Write`].
const fn default_risk(name: &str) -> Risk {
    if ends_with(name, ".read") { Risk::Read } else { Risk::Write }
}

/// `text` ends with `suffix` (usable in a `const fn`).
const fn ends_with(text: &str, suffix: &str) -> bool {
    let (text, suffix) = (text.as_bytes(), suffix.as_bytes());
    if suffix.len() > text.len() {
        return false;
    }
    let offset = text.len() - suffix.len();
    let mut index = 0;
    while index < suffix.len() {
        if text[offset + index] != suffix[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// A permission on data that sits at a unit of the organization tree (`org_id`): roles grant it at depth `own`,
/// `unit`, `subtree` or `tenant`.
///
/// It has no `Principal::require` / `Principal::has`: holding it at SOME unit says nothing about the record at hand.
/// Check one record with [`Principal::require_at`](super::Principal::require_at) (or `require_write_at`, `check`),
/// filter a list with [`Principal::scope`](super::Principal::scope), and pick the unit of a new record with
/// [`Principal::default_unit`](super::Principal::default_unit).
/// [`Principal::may_attempt`](super::Principal::may_attempt) is the early "may start at all" check before the
/// service checks the record itself.
///
/// ```
/// use autoxide_kernel::access::ScopedPermission;
///
/// pub const NOTES_WRITE: ScopedPermission =
///     ScopedPermission::new("notes.write", "Create, change and delete notes.");
/// ```
///
/// "Holds it somewhere" does not compile:
///
/// ```compile_fail
/// use autoxide_kernel::access::{Principal, ScopedPermission};
///
/// const NOTES_WRITE: ScopedPermission = ScopedPermission::new("notes.write", "Write notes.");
/// let principal = Principal::new(uuid::Uuid::nil(), ["notes.write".to_owned()]);
/// principal.require(&NOTES_WRITE).unwrap();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopedPermission(Permission);

impl ScopedPermission {
    /// Like [`Permission::new`], for data at a unit.
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        ScopedPermission(Permission { name, description, risk: default_risk(name), scoped: true })
    }

    /// Sets the risk level, like [`Permission::with_risk`].
    pub const fn with_risk(self, risk: Risk) -> Self {
        ScopedPermission(self.0.with_risk(risk))
    }

    /// The declaration as a plain [`Permission`] (for lists that hold both kinds: the manifest, a share kind).
    pub const fn permission(self) -> Permission {
        self.0
    }

    pub fn name(&self) -> &'static str {
        self.0.name
    }

    pub fn description(&self) -> &'static str {
        self.0.description
    }

    pub const fn risk(&self) -> Risk {
        self.0.risk
    }
}

impl From<ScopedPermission> for Permission {
    fn from(permission: ScopedPermission) -> Self {
        permission.0
    }
}

// Hàm kiểm theo nút (`require_at`, `scope`…) nhận cả hai kiểu qua `AsRef<Permission>`: module đang dùng
// `Permission::new(..).scoped()` vẫn biên dịch trong lúc chuyển sang `ScopedPermission`.
impl AsRef<Permission> for ScopedPermission {
    fn as_ref(&self) -> &Permission {
        &self.0
    }
}

impl AsRef<Permission> for Permission {
    fn as_ref(&self) -> &Permission {
        self
    }
}

impl Permission {
    /// `name`: `<module>.<action>`, the segments being lowercase letters, digits and `_`.
    /// `description`: an English sentence for the person granting permissions to read (shown in the API).
    ///
    /// Risk level derived from the name: `….read` is [`Risk::Read`], anything else is [`Risk::Write`];
    /// otherwise set it with [`with_risk`](Self::with_risk).
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        Permission { name, description, risk: default_risk(name), scoped: false }
    }

    /// Permission that applies to data with `org_id`: a role can grant it with depth `own`, `unit`,
    /// `subtree`. A permission that is not `scoped` is granted only at depth `tenant` and takes effect across
    /// the whole tenant regardless of which node the membership is at.
    pub const fn scoped(mut self) -> Self {
        self.scoped = true;
        self
    }

    /// Whether it is [`scoped`](Self::scoped).
    pub const fn is_scoped(&self) -> bool {
        self.scoped
    }

    /// Sets the risk level, e.g. `Permission::new("notes.purge", "…").with_risk(Risk::Destructive)`.
    pub const fn with_risk(mut self, risk: Risk) -> Self {
        self.risk = risk;
        self
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub const fn risk(&self) -> Risk {
        self.risk
    }
}
