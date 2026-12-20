// Kiểu khai báo của chia sẻ bản ghi: quan hệ, loại, cách tìm nút của bản ghi, người nhận. Tách khỏi `share.rs` theo
// trách nhiệm (phần còn lại là luật kiểm quyền qua chia sẻ).

use uuid::Uuid;

use crate::access::{OrgTarget, Permission};
use crate::error::Error;
use crate::tenancy::{OrgId, TenantContext};

/// One relation a share can carry on a kind of record, with the permissions it gives on that record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareRelation {
    name: &'static str,
    permissions: &'static [Permission],
}

impl ShareRelation {
    /// Relation `name` (lowercase letters and `_`, e.g. `viewer`) giving `permissions` on the shared record.
    pub const fn new(name: &'static str, permissions: &'static [Permission]) -> Self {
        ShareRelation { name, permissions }
    }

    /// The relation's name.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The permissions the relation gives on the shared record.
    pub fn permissions(&self) -> &'static [Permission] {
        self.permissions
    }
}

/// A kind of record that can be shared: its name (`<module>.<kind>`, the same as in the object registry), the
/// permission needed to manage its shares, and its relations.
///
/// ```
/// use autoxide_kernel::access::Permission;
/// use autoxide_kernel::unstable::access::{ShareKind, ShareRelation};
///
/// const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");
/// const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");
/// const NOTE_SHARES: ShareKind = ShareKind::new(
///     "notes.note",
///     NOTES_WRITE,
///     &[
///         ShareRelation::new("viewer", &[NOTES_READ]),
///         ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE]),
///     ],
/// );
/// assert_eq!(NOTE_SHARES.relation("editor").map(|relation| relation.permissions().len()), Some(2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareKind {
    name: &'static str,
    manage: Permission,
    relations: &'static [ShareRelation],
    guard: Option<Permission>,
}

impl ShareKind {
    /// Kind `name`; sharing a record needs `manage` on that record plus every permission of the relation given.
    pub const fn new(
        name: &'static str,
        manage: Permission,
        relations: &'static [ShareRelation],
    ) -> Self {
        ShareKind { name, manage, relations, guard: None }
    }

    /// Also requires `permission` to share a record the caller does not own (its owner, `OrgTarget::owner`, is someone
    /// else), or to choose it for an API key "for selected records only". For a kind whose readers may see less than the
    /// record holds (for example personal data that is masked unless they hold `<module>.read_personal`): whoever
    /// reaches the record only through their scope must not hand an unmasked view to others. The owner always may
    /// share. The permission is tenant-wide (held anywhere counts), so it fits a module that masks with
    /// `Principal::sees_personal`, not one that masks per unit. Without it a kind behaves as before.
    pub const fn guarded_by(mut self, permission: Permission) -> Self {
        self.guard = Some(permission);
        self
    }

    /// The permission [`guarded_by`](Self::guarded_by) names.
    pub fn guard(&self) -> Option<Permission> {
        self.guard
    }

    /// The kind's name, `<module>.<kind>`.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The permission needed (on the record) to list, grant and revoke its shares.
    pub fn manage(&self) -> Permission {
        self.manage
    }

    /// Every relation, in declaration order.
    pub fn relations(&self) -> &'static [ShareRelation] {
        self.relations
    }

    /// The relation named `name`.
    pub fn relation(&self, name: &str) -> Option<&'static ShareRelation> {
        self.relations.iter().find(|relation| relation.name == name)
    }

    /// Names of the relations that give `permission`.
    pub(crate) fn relations_giving(&self, permission: &Permission) -> Vec<&'static str> {
        self.relations
            .iter()
            .filter(|relation| relation.permissions.iter().any(|p| p.name() == permission.name()))
            .map(|relation| relation.name)
            .collect()
    }
}

/// Finds the unit and owner of a shareable record, so the kernel can check that the person sharing it may.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ShareTarget: Send + Sync {
    /// The unit and owner of record `id` of tenant `tenant`; `None` when it does not exist. Read the latest commit
    /// (`tenant.db().read_latest()`), not `read()`: a record is often shared right after it is created, and a read
    /// replica that has not caught up would answer 404.
    async fn target(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error>;

    /// The unit and owner of each record of `ids` that exists (at most 500 ids per call), read the same way. The
    /// default asks [`target`](Self::target) once per id; override it with one query: the offline sync feed asks for
    /// a page of records at once.
    async fn targets(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, OrgTarget)>, Error> {
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(target) = self.target(tenant, *id).await? {
                found.push((*id, target));
            }
        }
        Ok(found)
    }
}

/// Where the caller's access to one record comes from ([`Principal::access_on`](crate::access::Principal::access_on)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RecordAccess {
    /// Only their own permissions reach the record's unit (or they own it, at depth `own`); no share.
    Scope,
    /// A share of the record: with them, a role they hold, their unit, or the API key they call with — whether or not
    /// their own permissions also reach it (the owner chose to open it to them).
    Share,
}

/// Who a share is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShareSubject {
    /// One person.
    User(Uuid),
    /// Everyone holding a role (a group: SCIM groups are roles).
    Role(Uuid),
    /// Everyone whose membership is at this organization unit (exactly that unit, not the units below it).
    Org(OrgId),
    /// One API key (choosing the records of a key created "for selected records only").
    ApiKey(Uuid),
}

impl ShareSubject {
    /// The value of the `subject_kind` column: `user`, `role`, `org`, `api_key`.
    pub fn kind(&self) -> &'static str {
        match self {
            ShareSubject::User(_) => "user",
            ShareSubject::Role(_) => "role",
            ShareSubject::Org(_) => "org",
            ShareSubject::ApiKey(_) => "api_key",
        }
    }

    /// The value of the `subject_id` column.
    pub fn id(&self) -> Uuid {
        match self {
            ShareSubject::User(id) | ShareSubject::Role(id) | ShareSubject::ApiKey(id) => *id,
            ShareSubject::Org(org) => org.as_uuid(),
        }
    }

    /// The subject from its stored kind and id; `None` for an unknown kind.
    pub fn parse(kind: &str, id: Uuid) -> Option<Self> {
        Some(match kind {
            "user" => ShareSubject::User(id),
            "role" => ShareSubject::Role(id),
            "org" => ShareSubject::Org(OrgId::from_uuid(id)),
            "api_key" => ShareSubject::ApiKey(id),
            _ => return None,
        })
    }
}
