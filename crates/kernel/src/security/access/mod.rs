//! Access control: permissions declared by modules, and "who is calling" ([`Principal`]).
//!
//! - Each module declares its permissions through `Manifest::permissions`. Names are written
//!   `<module>.<action>` (e.g. `notes.write`, `auth.roles.manage`); the core validates names at
//!   startup and collects them into one catalog (`PermissionCatalog`, experimental).
//! - One module (usually `auth`) publishes the trait `Authenticator` (experimental): it reads the
//!   `Authorization` header and returns the [`Principal`]. The kernel attaches it to every request.
//! - A handler that needs sign-in takes `principal: Principal` as a parameter, then calls
//!   `principal.require(&NOTES_WRITE)?`. A missing permission returns 403 `permission_denied`.
//! - A public endpoint (anyone can call it, signed-in users see more) takes `principal: Option<Principal>`:
//!   without `Authorization` it is `None`; if one is sent but is wrong it is still 401 like a normal endpoint
//!   — it is not silently treated as a guest. The OpenAPI documentation of that handler declares
//!   `security((), ("bearer" = []))`.
//!
//! This way business modules check permissions without depending on the `auth` module, and the `auth`
//! module can be replaced by another authentication method without any module needing changes.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{FromRequestParts, OptionalFromRequestParts};
use axum::http::header;
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod any_of;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod authenticator;
mod bound;
pub(crate) mod catalog;
pub(crate) mod decision;
mod limits;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod oauth;
#[cfg(test)]
mod properties;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod share;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod step_up;
mod types;

// Phần ngoài tập ổn định: trong kernel vẫn gọi `crate::access::…`; bên ngoài đi qua
// `autoxide_kernel::unstable::access::…` (feature `unstable`). Tắt feature thì phần chỉ module dùng thành "không ai
// gọi": `allow` là vì thế, không phải mã chết.
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use crate::ops::shares::Shares;
pub(crate) use authenticator::Authenticator;
pub(crate) use bound::{covered, within_fence};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use catalog::{PermissionCatalog, PermissionConflict};
pub use decision::Decision;
pub(crate) use limits::read_only_access;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use oauth::{AuthorizationServer, OAuthAccess, canonical_resource};
pub(crate) use share::SelfShare;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use share::{ShareKind, ShareRelation, ShareSubject, ShareTarget};
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use step_up::StepUp;
pub use types::{
    AccessPath, ActorKind, Grant, OrgTarget, Permission, Realm, Risk, Scope, ScopedPermission,
};

use crate::error::Error;

use crate::tenancy::{DEFAULT_TENANT, OrgId, OrgTree, TenantId, root_of};

/// The authenticated caller of the API: which user and which permissions they have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    user_id: Uuid,
    grants: Grants,
    /// ID of the API key, when the request arrives with an API key instead of a login session.
    api_key: Option<Uuid>,
    /// The caller's tenant: the default tenant unless the credential carries another tenant.
    tenant: TenantId,
    /// The platform tenant of staff entering another tenant through the `Autoxide-Tenant` header.
    operator_from: Option<TenantId>,
    /// Staff or end user.
    realm: Realm,
    /// Fence of a node-bound API key: all permissions take effect only within this branch.
    fence: Option<OrgId>,
    /// The route into the current tenant.
    access: AccessPath,
    /// Kind of actor from the credential (API key `agent`, `service`…).
    kind: ActorKind,
    /// Permissions banned by a role (deny wins over allow): removed from `grants`; the names are
    /// kept so the error states the reason (`denied_by_role`) rather than "missing". Permissions outside the
    /// tenant's guardrail are also removed, with the reason `outside_guardrail`.
    denied: Arc<BTreeMap<String, &'static str>>,
    /// IP ranges allowed to call (the API key declares `allowed_ips`); `None`: any address.
    networks: Option<Arc<Vec<crate::config::IpRange>>>,
    /// Re-confirmation for sensitive actions; `None`: not required.
    step_up: Option<StepUp>,
    /// Units already shown to exist while checking permissions (shared by clones; never compared).
    known_units: decision::KnownUnits,
    /// What record shares apply to: the caller's roles, and whether an API key may reach only the records
    /// shared with it.
    sharing: share::Sharing,
    /// Read-only access (platform staff under a read-only support grant): every change is refused.
    read_only: bool,
    /// Access kept from the tenant: its request log skips the caller.
    concealed: bool,
    /// "View as": the person who looks through this caller's eyes, read-only.
    viewer: Option<Uuid>,
    /// The OAuth grant when the request arrived with an OAuth access token.
    oauth: Option<Arc<OAuthAccess>>,
    /// Rebuilt from a [`PrincipalSnapshot`] (a job or an approved command running later): the credential is
    /// [`Credential::Job`](oauth::Credential::Job), never the person's session.
    restored: bool,
    /// The sign-in session the request arrived with (attached by the authenticating module), so a service can check
    /// inside its write transaction that the session was not ended meanwhile.
    session: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Grants {
    /// All permissions at depth `tenant`, including permissions added later (role `admin`).
    All,
    /// Permission → its grants (node, depth). A name being present means having the permission at at least one node.
    Only(Arc<BTreeMap<String, Vec<Grant>>>),
}

/// Snapshot of a [`Principal`] to write into a job's payload: the job runs later, with no
/// request, but must check permissions exactly as the person who requested it — the same grants at the same
/// nodes, the same API key fence. If permissions are revoked after the job is enqueued, the job still runs
/// with the permissions at request time (like every job queue): jobs are short and audited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalSnapshot {
    user_id: Uuid,
    /// `None`: all permissions (role `admin`).
    grants: Option<Vec<(String, Uuid, Scope)>>,
    api_key: Option<Uuid>,
    tenant: Uuid,
    operator_from: Option<Uuid>,
    realm: Realm,
    fence: Option<Uuid>,
    access: AccessPath,
    #[serde(default)]
    kind: ActorKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    denied: Vec<String>,
    /// OAuth grant and client when the caller was an OAuth client: the job keeps acting as that client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth: Option<(Uuid, String)>,
    /// Roles and the record fence of the caller (record shares).
    #[serde(default)]
    sharing: share::Sharing,
    /// Read-only access: every change is refused (`Principal::read_only`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    read_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    concealed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer: Option<Uuid>,
}

impl PrincipalSnapshot {
    /// Rebuilds the snapshotted caller.
    pub fn restore(&self) -> Principal {
        let grants = match &self.grants {
            None => Grants::All,
            Some(list) => {
                let mut map: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
                for (permission, org, scope) in list {
                    map.entry(permission.clone())
                        .or_default()
                        .push(Grant::new(OrgId::from_uuid(*org), *scope));
                }
                Grants::Only(Arc::new(map))
            }
        };
        Principal {
            user_id: self.user_id,
            grants,
            api_key: self.api_key,
            tenant: TenantId::from_uuid(self.tenant),
            operator_from: self.operator_from.map(TenantId::from_uuid),
            realm: self.realm,
            fence: self.fence.map(OrgId::from_uuid),
            access: self.access,
            kind: self.kind,
            denied: Arc::new(
                self.denied.iter().map(|name| (name.clone(), DENIED_BY_ROLE)).collect(),
            ),
            // Job chạy không có request nên không có địa chỉ để kiểm: địa chỉ đã kiểm lúc yêu cầu.
            networks: None,
            // Job không có phiên để xác nhận lại: đã kiểm lúc yêu cầu.
            step_up: None,
            known_units: decision::KnownUnits::default(),
            sharing: self.sharing.clone(),
            read_only: self.read_only,
            concealed: self.concealed,
            viewer: self.viewer,
            // Job không qua HTTP nên không có resource để kiểm audience: chỉ giữ loại credential.
            oauth: self.oauth.as_ref().map(|(grant, client)| {
                Arc::new(OAuthAccess::new(*grant, client.clone(), String::new()))
            }),
            restored: true,
            // Job không có phiên: chỉ request mang phiên.
            session: None,
        }
    }

    /// The person who made the request.
    pub fn user_id(&self) -> Uuid {
        self.user_id
    }
}

impl Principal {
    /// Snapshots the caller so a job running later checks permissions as them ([`PrincipalSnapshot::restore`]).
    pub fn snapshot(&self) -> PrincipalSnapshot {
        let grants = match &self.grants {
            Grants::All => None,
            Grants::Only(map) => Some(
                map.iter()
                    .flat_map(|(permission, grants)| {
                        grants
                            .iter()
                            .map(|grant| (permission.clone(), grant.org.as_uuid(), grant.scope))
                    })
                    .collect(),
            ),
        };
        PrincipalSnapshot {
            user_id: self.user_id,
            grants,
            api_key: self.api_key,
            tenant: self.tenant.as_uuid(),
            operator_from: self.operator_from.map(|tenant| tenant.as_uuid()),
            realm: self.realm,
            fence: self.fence.map(|fence| fence.as_uuid()),
            access: self.access,
            kind: self.kind,
            // Quyền chờ MFA không phải lệnh cấm: không mang sang job (khôi phục thì thành `denied_by_role`).
            denied: self
                .denied
                .iter()
                .filter(|(_, reason)| **reason != AWAITING_MFA)
                .map(|(name, _)| name.clone())
                .collect(),
            oauth: self
                .oauth
                .as_ref()
                .map(|access| (access.grant_id(), access.client_id().to_owned())),
            sharing: self.sharing.clone(),
            read_only: self.read_only,
            concealed: self.concealed,
            viewer: self.viewer,
        }
    }
}

impl Principal {
    /// Sets the kind of actor (the authenticator, by API key kind).
    pub fn with_actor_kind(mut self, kind: ActorKind) -> Self {
        self.kind = kind;
        self
    }

    /// Kind of actor: `Support` when entering through a support access grant, otherwise by credential.
    pub fn actor_kind(&self) -> ActorKind {
        // Client OAuth luôn là agent, dù bộ xác thực có quên đặt loại.
        if self.oauth.is_some() {
            return ActorKind::Agent;
        }
        match self.access {
            AccessPath::Support(_) => ActorKind::Support,
            _ => self.kind,
        }
    }

    /// The user `user_id` with exactly the permissions `permissions`, at depth `tenant`. The grants sit at the
    /// default tenant's root node; [`in_tenant`](Self::in_tenant) moves them to the root of the tenant the caller
    /// enters, so they count as held at that root (for example by [`require_at_root`](Self::require_at_root)) and
    /// `TestApp::user_in` builds a tenant administrator.
    pub fn new(user_id: Uuid, permissions: impl IntoIterator<Item = String>) -> Self {
        let root = root_of(DEFAULT_TENANT);
        Principal::with_grants(
            user_id,
            permissions.into_iter().map(|permission| (permission, Grant::new(root, Scope::Tenant))),
        )
    }

    /// The user `user_id` with the grants `(permission, grant)` — one permission can have several
    /// grants at several nodes; the permission is their union.
    pub fn with_grants(user_id: Uuid, grants: impl IntoIterator<Item = (String, Grant)>) -> Self {
        let mut map: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
        for (permission, grant) in grants {
            let list = map.entry(permission).or_default();
            if !list.contains(&grant) {
                list.push(grant);
            }
        }
        Principal::with(user_id, Grants::Only(Arc::new(map)))
    }

    /// The user `user_id` with every permission.
    pub fn with_all_permissions(user_id: Uuid) -> Self {
        Principal::with(user_id, Grants::All)
    }

    fn with(user_id: Uuid, grants: Grants) -> Self {
        Principal {
            user_id,
            grants,
            api_key: None,
            tenant: DEFAULT_TENANT,
            operator_from: None,
            realm: Realm::Staff,
            fence: None,
            access: AccessPath::Direct,
            kind: ActorKind::Human,
            denied: Arc::default(),
            networks: None,
            step_up: None,
            known_units: decision::KnownUnits::default(),
            sharing: share::Sharing::default(),
            read_only: false,
            concealed: false,
            viewer: None,
            oauth: None,
            restored: false,
            session: None,
        }
    }

    /// The end user `user_id`: can sign in, has no permissions.
    pub fn end_user(user_id: Uuid) -> Self {
        let mut principal = Principal::with(user_id, Grants::Only(Arc::default()));
        principal.realm = Realm::EndUser;
        principal
    }

    /// Staff or end user.
    pub fn realm(&self) -> Realm {
        self.realm
    }

    /// All permissions take effect only within the branch of node `org` (node-bound API key). The tenant's
    /// root node means no fence.
    pub fn with_fence(mut self, org: OrgId) -> Self {
        self.fence = Some(org);
        self
    }

    /// The fence currently in effect; `None` when there is none (including when the fence is at the root node).
    pub fn fence(&self) -> Option<OrgId> {
        self.fence.filter(|org| *org != root_of(self.tenant))
    }

    /// Marks the route into the current tenant (delegation, support).
    pub fn with_access(mut self, access: AccessPath) -> Self {
        self.access = access;
        self
    }

    /// The route into the current tenant.
    pub fn access(&self) -> AccessPath {
        self.access
    }

    /// Keeps only the permissions in `names`, each with exactly the grants (node, depth) it currently has —
    /// e.g. an API key's permissions = the key's permissions ∩ the key owner's current permissions.
    #[must_use]
    pub fn only<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        let root = root_of(self.tenant);
        let names: Vec<&str> = names.into_iter().collect();
        // Permission ngoài danh sách của key: bật MFA cũng không mở được, nên không gợi ý bật MFA.
        self.forget_awaiting_mfa(|name| names.contains(&name));
        let mut kept: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
        for name in names {
            let grants = match &self.grants {
                Grants::All => vec![Grant::new(root, Scope::Tenant)],
                Grants::Only(map) => map.get(name).cloned().unwrap_or_default(),
            };
            if !grants.is_empty() {
                kept.insert(name.to_owned(), grants);
            }
        }
        self.grants = Grants::Only(Arc::new(kept));
        self
    }

    /// Removes the permissions `denied` (deny wins over allow — when one role bans a permission no
    /// other role, including a full-access role, can grant it back). A person with every permission becomes a
    /// person with every permission of `catalog` (depth `tenant`) except the banned part; permissions are
    /// reloaded on every request, so a permission added later is still present on the next request.
    #[must_use]
    #[autoxide_macros::unstable_pub]
    pub fn without(
        self,
        denied: impl IntoIterator<Item = String>,
        catalog: &PermissionCatalog,
    ) -> Self {
        let denied: BTreeSet<String> = denied.into_iter().collect();
        self.remove(|name| denied.contains(name), DENIED_BY_ROLE, catalog)
    }

    /// Keeps only the permissions inside the tenant's guardrail (like AWS SCPs): the parent tenant /
    /// platform sets the maximum permissions for a child tenant, and no role of the child tenant — including
    /// `admin` — can exceed it. `allowed`: `None` when the tenant has no guardrail.
    #[must_use]
    #[autoxide_macros::unstable_pub]
    pub fn within(self, allowed: Option<&BTreeSet<String>>, catalog: &PermissionCatalog) -> Self {
        let Some(allowed) = allowed else { return self };
        self.remove(|name| !allowed.contains(name), OUTSIDE_GUARDRAIL, catalog)
    }

    /// Removes every permission selected by `drop`, recording `reason` for later errors.
    fn remove(
        mut self,
        drop: impl Fn(&str) -> bool,
        reason: &'static str,
        catalog: &PermissionCatalog,
    ) -> Self {
        let root = root_of(self.tenant);
        let mut kept: BTreeMap<String, Vec<Grant>> = match &self.grants {
            Grants::All => catalog
                .iter()
                .map(|permission| {
                    (permission.name.to_owned(), vec![Grant::new(root, Scope::Tenant)])
                })
                .collect(),
            Grants::Only(map) => (**map).clone(),
        };
        let mut removed: Vec<String> = Vec::new();
        // Tên bị bỏ ghi theo danh mục: cả permission người gọi chưa từng có cũng mang lý do đúng.
        for permission in catalog.iter() {
            if drop(permission.name) {
                removed.push(permission.name.to_owned());
            }
        }
        for name in kept.keys() {
            if drop(name) && !removed.contains(name) {
                removed.push(name.clone());
            }
        }
        // Không bỏ gì: giữ nguyên, kể cả "mọi permission" (gồm cả permission thêm sau).
        if removed.is_empty() {
            return self;
        }
        kept.retain(|name, _| !drop(name));
        self.grants = Grants::Only(Arc::new(kept));
        let mut all = (*self.denied).clone();
        for name in removed {
            // Lý do đầu tiên giữ nguyên: rào áp sau role cấm, nhưng permission bị cả hai chặn
            // thì nói lý do của role (người trong khách sửa được). "Chờ MFA" thì nhường: bật MFA cũng không mở được.
            let entry = all.entry(name).or_insert(reason);
            if *entry == AWAITING_MFA {
                *entry = reason;
            }
        }
        self.denied = Arc::new(all);
        self
    }

    // `IpRange` là kiểu thử nghiệm (`unstable::config`): chỉ module dựng `Principal` (auth) gọi hàm này.
    /// Accepts requests only from the ranges `networks` (the API key declares `allowed_ips`). An empty list
    /// means no restriction.
    #[must_use]
    #[autoxide_macros::unstable_pub]
    pub fn with_networks(mut self, networks: Vec<crate::config::IpRange>) -> Self {
        self.networks = (!networks.is_empty()).then(|| Arc::new(networks));
        self
    }

    /// `Ok` when the request from address `client` is allowed; otherwise 403 `network_not_allowed`. If the
    /// address is unknown (not over HTTP) and the credential has a range restriction, it is rejected: no
    /// guessing.
    pub fn admits(&self, client: Option<std::net::IpAddr>) -> Result<(), Error> {
        let Some(networks) = &self.networks else { return Ok(()) };
        if client.is_some_and(|ip| networks.iter().any(|range| range.contains(ip))) {
            return Ok(());
        }
        Err(Error::forbidden(
            "network_not_allowed",
            "This credential can only be used from the IP addresses it lists, and this request \
             comes from another address. Call from an allowed network, or change the key's \
             allowed addresses.",
        ))
    }

    /// The permission `name` is banned by a role or lies outside the tenant's guardrail.
    pub fn is_denied(&self, name: &str) -> bool {
        self.denied.get(name).is_some_and(|reason| *reason != AWAITING_MFA)
    }

    /// The permission `name` lies outside the tenant's guardrail (and no role of the caller bans it): nobody
    /// in this tenant can hold it, so lifting a ban on it opens nothing.
    pub fn outside_guardrail(&self, name: &str) -> bool {
        self.denied.get(name) == Some(&OUTSIDE_GUARDRAIL)
    }

    /// Records that the permissions `pending` come from a role requiring two-step sign-in that the caller has
    /// not set up yet (so the role is held back). Nothing is granted or removed: a missing permission among them
    /// is then refused with 403 `mfa_enrollment_required` instead of `permission_denied`, telling the caller to
    /// turn on two-step sign-in. Apply after `without` and before narrowing to an API key or an
    /// OAuth grant ([`only`](Self::only), `within_scope`); a ban or the guardrail still wins.
    #[must_use]
    pub fn awaiting_mfa(mut self, pending: impl IntoIterator<Item = String>) -> Self {
        let mut all = (*self.denied).clone();
        let mut changed = false;
        for name in pending {
            if !self.allows(&name) && !all.contains_key(&name) {
                all.insert(name, AWAITING_MFA);
                changed = true;
            }
        }
        if changed {
            self.denied = Arc::new(all);
        }
        self
    }

    /// Drops the "waiting for two-step sign-in" note of every permission `keep` rejects (an API key or OAuth
    /// grant that leaves it out: turning on two-step sign-in would not open it).
    fn forget_awaiting_mfa(&mut self, keep: impl Fn(&str) -> bool) {
        if self.denied.iter().any(|(name, reason)| *reason == AWAITING_MFA && !keep(name)) {
            let mut all = (*self.denied).clone();
            all.retain(|name, reason| *reason != AWAITING_MFA || keep(name));
            self.denied = Arc::new(all);
        }
    }

    /// Error 403 `permission_denied` for `permission`, with the `reason` `denied_by_role`,
    /// `outside_guardrail`, `read_only` or `missing`; 403 `mfa_enrollment_required` when the permission waits
    /// for two-step sign-in ([`awaiting_mfa`](Self::awaiting_mfa)).
    fn refuse(&self, permission: &Permission) -> Error {
        let reason = self.denied.get(permission.name).copied().unwrap_or("missing");
        let error = if reason == AWAITING_MFA {
            mfa_enrollment_required(permission.name)
        } else {
            permission_denied(permission).with_reason(reason)
        };
        oauth::challenge_scope(error, reason, permission.name)
    }

    /// Default node for a new record when the creator does not choose one: the root node if they
    /// have `permission` for the whole tenant (the fence node of an API key bound to a branch); the only node if all their grants are at one node; `None` when
    /// they work at several nodes (they must choose) or do not have `permission`.
    pub(crate) fn home_org<P: AsRef<Permission> + ?Sized>(
        &self,
        tenant: TenantId,
        permission: &P,
    ) -> Option<OrgId> {
        let permission = permission.as_ref();
        let grants = self.role_grants(permission);
        let first = grants.first()?;
        if grants.iter().any(|grant| grant.scope == Scope::Tenant) {
            // API key rào ở một nút: gốc khách nằm ngoài rào (ghi ở đó bị từ chối), nút rào là chỗ duy nhất phủ cả nhánh.
            return Some(self.fence().unwrap_or_else(|| root_of(tenant)));
        }
        grants.iter().all(|grant| grant.org == first.org).then_some(first.org)
    }

    /// All grants by permission (name → grants); `None` when they have every permission at depth `tenant`.
    pub fn grant_map(&self) -> Option<&BTreeMap<String, Vec<Grant>>> {
        match &self.grants {
            Grants::All => None,
            Grants::Only(map) => Some(map),
        }
    }

    /// Whether the caller works at node `org`: any grant (any permission) at depth
    /// `tenant`, or `unit` / `subtree` covering that node, and `org` inside the fence of a node-bound API key. Used
    /// when the caller names a node for something not tied to one particular permission (e.g. a node-bound API key).
    pub async fn reaches<D: crate::db::Executor>(&self, db: &D, org: OrgId) -> Result<bool, Error> {
        let db = &crate::db::Via::of(db);
        // Rào nút của API key: mọi grant chỉ có hiệu lực trong nhánh rào, như `check` / `scope`.
        if let Some(fence) = self.fence()
            && fence != org
            && !OrgTree::is_within(db, self.tenant, org, &[fence]).await?
        {
            return Ok(false);
        }
        let Grants::Only(map) = &self.grants else { return Ok(true) };
        let mut subtrees = Vec::new();
        for grant in map.values().flatten() {
            match grant.scope {
                Scope::Tenant => return Ok(true),
                Scope::Unit | Scope::Own if grant.org == org => return Ok(true),
                Scope::Subtree => subtrees.push(grant.org),
                Scope::Unit | Scope::Own => {}
            }
        }
        if subtrees.is_empty() {
            return Ok(false);
        }
        OrgTree::is_within(db, self.tenant, org, &subtrees).await
    }

    /// The grants of `permission`, for the kernel's own filters (modules use [`check`](Self::check),
    /// [`scope`](Self::scope), [`default_unit`](Self::default_unit)); empty when there are none. A permission that is
    /// not a `ScopedPermission` becomes a `tenant` grant wherever it has a grant (effective across the whole tenant).
    ///
    /// For an API key "for selected records only" ([`has_record_fence`](Self::has_record_fence)) a permission of a
    /// shareable kind has NO grant here: a module that filters by these grants itself reaches none of those records
    /// (it fails closed), and only `check_on` / `scope_on` (experimental) open the records
    /// shared with the key. The unit fence of an API key ([`fence`](Self::fence)) is NOT applied: a module filtering
    /// by these grants intersects with it itself. Prefer [`check`](Self::check), [`scope`](Self::scope) and their
    /// `*_on` forms, which apply both fences.
    pub(crate) fn grants<P: AsRef<Permission> + ?Sized>(&self, permission: &P) -> Vec<Grant> {
        let permission = permission.as_ref();
        // Key chỉ-bản-ghi-đã-chọn: module tự lọc theo grant không phải tự nhớ xét rào bản ghi — kernel đóng sẵn.
        if self.fenced_out(permission) {
            return Vec::new();
        }
        self.role_grants(permission)
    }

    /// What the caller's roles grant for `permission`, before either fence of an API key: for the kernel's own
    /// decision functions (they apply the fences themselves) and for picking a default unit.
    pub(super) fn role_grants(&self, permission: &Permission) -> Vec<Grant> {
        let tenant_wide = vec![Grant::new(root_of(self.tenant), Scope::Tenant)];
        match &self.grants {
            Grants::All => tenant_wide,
            Grants::Only(map) => match map.get(permission.name) {
                None => Vec::new(),
                Some(_) if !permission.is_scoped() => tenant_wide,
                Some(list) => list.clone(),
            },
        }
    }

    /// The caller belongs to tenant `tenant` (the authenticator sets it from the tenant in the credential).
    ///
    /// Grants (and a fence) at the root node of the previous tenant move to the root node of `tenant`: a grant
    /// at a tenant's root means "the whole tenant", never a branch of another tenant. Not for platform staff
    /// entering a tenant ([`operating`](Self::operating)): their grants stay at their own tenant's root.
    pub fn in_tenant(mut self, tenant: TenantId) -> Self {
        self.move_root_grants(tenant);
        self.tenant = tenant;
        self
    }

    /// The request's tenant: the credential's tenant, or the tenant that platform staff are entering.
    pub fn tenant_id(&self) -> TenantId {
        self.tenant
    }

    /// The platform tenant of staff entering another tenant (`Autoxide-Tenant`); `None` when calling within
    /// their own tenant.
    pub fn operator_from(&self) -> Option<TenantId> {
        self.operator_from
    }

    /// Platform staff enter tenant `target`: permissions are kept, the request's tenant changes.
    pub fn operating(mut self, target: TenantId) -> Self {
        if target != self.tenant {
            self.operator_from = Some(self.tenant);
            self.tenant = target;
        }
        self
    }

    /// Marks that the request arrived with API key `id`.
    pub fn via_api_key(mut self, id: Uuid) -> Self {
        self.api_key = Some(id);
        self
    }

    /// ID of the API key if the request arrived with an API key.
    pub fn api_key_id(&self) -> Option<Uuid> {
        self.api_key
    }

    /// Marks that the request arrived with the sign-in session `id` (the authenticating module attaches it).
    #[must_use]
    #[autoxide_macros::unstable_pub]
    pub fn with_session(mut self, id: Uuid) -> Self {
        self.session = Some(id);
        self
    }

    /// ID of the sign-in session the request arrived with, if the authenticating module attached one: a service
    /// that hands out lasting access re-checks inside its write transaction that this session is still live.
    #[autoxide_macros::unstable_pub]
    pub fn session_id(&self) -> Option<Uuid> {
        self.session
    }

    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    /// Whether it has every permission (including permissions that did not exist when granted).
    pub fn has_all_permissions(&self) -> bool {
        self.grants == Grants::All
    }

    /// The explicitly granted permissions (at any depth), in name order. Empty when
    /// [`has_all_permissions`](Self::has_all_permissions).
    pub fn permissions(&self) -> Vec<String> {
        match &self.grants {
            Grants::All => Vec::new(),
            Grants::Only(map) => map.keys().cloned().collect(),
        }
    }

    pub fn has(&self, permission: &Permission) -> bool {
        self.allows(permission.name)
    }

    /// Like [`has`](Self::has), by permission name (e.g. a name sent by the client). Having it at any
    /// depth counts as having it.
    pub fn allows(&self, permission: &str) -> bool {
        match &self.grants {
            Grants::All => true,
            Grants::Only(map) => map.contains_key(permission),
        }
    }

    /// `Ok` if it has `permission` (at any depth); otherwise a 403 `permission_denied` error naming
    /// it (`mfa_enrollment_required` when it waits for two-step sign-in, see
    /// [`awaiting_mfa`](Self::awaiting_mfa)). Node-scoped data is checked further with [`require_at`](Self::require_at) or
    /// [`scope`](Self::scope).
    pub fn require(&self, permission: &Permission) -> Result<(), Error> {
        if self.has(permission) {
            return self.fresh_for(permission);
        }
        Err(self.refuse(permission))
    }
}

impl Principal {
    /// The early check of a [`ScopedPermission`]: `Ok` if the caller holds it at some unit (and, for a sensitive
    /// one, re-confirmed recently); otherwise the error [`require`](Self::require) gives. NOT enough to touch a
    /// record: the service then checks the record's unit with [`require_at`](Self::require_at) /
    /// [`require_write_at`](Self::require_write_at) or filters with [`scope`](Self::scope).
    pub fn may_attempt(&self, permission: &ScopedPermission) -> Result<(), Error> {
        self.require(permission.as_ref())
    }

    /// The unit of a new record when the creator does not name one: the tenant's root for a caller who holds
    /// `permission` across the tenant (the fence unit of an API key bound to a branch); the only unit when every
    /// grant is at one unit. Errors: `permission_denied` without a grant (also an API key for selected records
    /// only, for a kind it shares), and 422 `org_required` (field `org_id`) when the caller works at several units
    /// and must choose. The write still checks the unit with [`require_write_at`](Self::require_write_at).
    pub fn default_unit<P: AsRef<Permission> + ?Sized>(
        &self,
        permission: &P,
    ) -> Result<OrgId, Error> {
        let permission = permission.as_ref();
        if self.fenced_out(permission) {
            return Err(self.refuse(permission));
        }
        self.home_org(self.tenant, permission).ok_or_else(|| {
            if self.role_grants(permission).is_empty() {
                self.refuse(permission)
            } else {
                org_required()
            }
        })
    }
}

/// 422 `org_required`: the caller works at several units, so the request must name the unit (`org_id`).
fn org_required() -> Error {
    Error::new(
        crate::error::ErrorKind::Validation,
        "org_required",
        "You work in several organization units: give `org_id` for the new record.",
    )
    .with_field(crate::error::FieldError::new(
        "org_id",
        "required",
        "is required: you work in several organization units",
    ))
}

/// Reason of `permission_denied`: a role of the caller bans the permission.
const DENIED_BY_ROLE: &str = "denied_by_role";
/// Reason of `permission_denied`: the permission lies outside the guardrail the parent tenant set for this tenant.
const OUTSIDE_GUARDRAIL: &str = "outside_guardrail";

fn permission_denied(permission: &Permission) -> Error {
    Error::forbidden(
        "permission_denied",
        "This action needs the permission `{permission}`. Ask an administrator for a role that \
         has it.",
    )
    .with_param("permission", permission.name)
}

/// Reason recorded by [`Principal::awaiting_mfa`]: the permission comes from a role requiring two-step sign-in
/// that the caller has not set up yet.
pub(super) const AWAITING_MFA: &str = "awaiting_mfa";

pub(super) fn mfa_enrollment_required(permission: &str) -> Error {
    Error::forbidden(
        "mfa_enrollment_required",
        "This action needs the permission `{permission}`, which comes from a role that requires \
         two-step sign-in. Turn on two-step sign-in for your account (an authenticator app, or add a \
         passkey), then try again.",
    )
    .with_param("permission", permission)
}

fn org_out_of_scope(org: OrgId, permission: &Permission) -> Error {
    Error::forbidden(
        "org_out_of_scope",
        "The organization unit `{org}` is outside the scope of your permission `{permission}`. \
         Choose a unit you work in, or ask an administrator for a wider scope.",
    )
    .with_param("org", org.as_uuid())
    .with_param("permission", permission.name)
}

// Handler viết `principal: Principal` thì axum gọi hàm này trước khi chạy handler:
// request không xác thực được bị trả lỗi ngay, handler không bao giờ chạy.
impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let authenticator =
            parts.extensions.get::<Arc<dyn Authenticator>>().cloned().ok_or_else(|| {
                Error::internal(
                    "an endpoint needs a signed-in user, but no module provides \
                     `dyn Authenticator`; register the `auth` module",
                )
            })?;
        // Xác thực và kiểm khách của credential với tên miền / header. `Box::pin`: future
        // này lồng nhiều tầng (bộ xác thực, sổ database); đóng hộp để future của mọi handler nhận
        // `Principal` không phình theo, tránh vượt giới hạn độ sâu của trình biên dịch.
        let principal =
            Box::pin(crate::tenancy::request::authenticate(&authenticator, parts)).await?;
        // Vào bằng quyền chỉ đọc: mọi lệnh ghi bị từ chối trước handler, kể cả endpoint chỉ đòi quyền đọc.
        principal.ensure_may_write(&parts.method)?;
        Ok(principal)
    }
}

// Handler viết `principal: Option<Principal>`: endpoint công khai. Không có header
// `Authorization` thì `None` (kể cả khi chưa module nào xác thực); có thì xác thực như
// trên, sai là lỗi.
impl<S: Send + Sync> OptionalFromRequestParts<S> for Principal {
    type Rejection = Error;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        if !parts.headers.contains_key(header::AUTHORIZATION) {
            return Ok(None);
        }
        <Principal as FromRequestParts<S>>::from_request_parts(parts, state).await.map(Some)
    }
}

#[cfg(test)]
mod tests;
