//! Record shares: the table `kernel_shares`, the registry of shareable kinds and the service that
//! grants and revokes shares. The access rule itself (what a share lets a caller reach) lives with the rest of the
//! access decision in [`crate::access`] (`check_on` / `scope_on`).
//!
//! - `kernel_shares` (tenant level, every data database): `object_kind` + `object_id` (the record), `subject_kind`
//!   (`user` / `role` / `org` / `api_key`) + `subject_id`, `relation`, `expires_at` (NULL: until revoked),
//!   `granted_by`, `created_at`. Unique (`tenant_id`, `object_kind`, `object_id`, `subject_kind`, `subject_id`,
//!   `relation`); index (`tenant_id`, `subject_kind`, `subject_id`, `object_kind`, `object_id`) for the access
//!   subquery, and (`tenant_id`, `object_kind`, `object_id`, `id`) for the paged list of a record's shares.
//! - Granting never hands out access the granter lacks: they need the kind's manage permission on the record and
//!   every permission of the relation on it (through their scope or their own shares).
//! - Shares to an API key are made only when the key is created "for selected records only" (module `auth`,
//!   [`Shares::prepare_for_key`] + [`Shares::grant_to_key`]): a key's records are part of the key, chosen by its
//!   owner while signed in.
//! - Events `kernel.share_granted` / `kernel.share_revoked` (audit), in the same transaction as the change.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::access::share::ShareRow;
use crate::access::{Decision, Permission, Principal, ShareKind, ShareSubject, ShareTarget};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::event::{Actor, EventInfo, Outbox};
use crate::pagination::{Page, PageRequest};
use crate::tenancy::{OrgTree, TenantContext};
use crate::time::Timestamp;

mod http;

pub(crate) use http::{routes, tools};

/// Event: a record was shared (or an existing share got a new expiry).
pub(crate) const SHARE_GRANTED: EventInfo =
    EventInfo::of::<Granted>("A record was shared with a person, role, unit or API key.");
/// Event: a share was revoked.
pub(crate) const SHARE_REVOKED: EventInfo =
    EventInfo::of::<Revoked>("A share of a record was revoked.");

/// A record shared with someone, or no longer shared.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct ShareChanged {
    object_kind: String,
    object_id: Uuid,
    subject_kind: String,
    subject_id: Uuid,
    relation: String,
    expires_at: Option<Timestamp>,
}

/// Payload of `kernel.share_granted`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(transparent)]
struct Granted(ShareChanged);

/// Payload of `kernel.share_revoked`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(transparent)]
struct Revoked(ShareChanged);

impl crate::event::Event for Granted {
    const NAME: &'static str = "kernel.share_granted";
}

impl crate::event::Event for Revoked {
    const NAME: &'static str = "kernel.share_revoked";
}

/// A share of a record.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct Share {
    pub id: Uuid,
    /// Kind of the shared record, `<module>.<kind>` (e.g. `notes.note`).
    #[schema(example = "notes.note")]
    pub object_kind: String,
    /// Id of the shared record.
    pub object_id: Uuid,
    /// `user`, `role`, `org` (everyone whose membership is at that unit) or `api_key`.
    #[schema(example = "user")]
    pub subject_kind: String,
    /// Id of the user, role, organization unit or API key.
    pub subject_id: Uuid,
    /// The relation (e.g. `viewer`, `editor`); the kind lists its relations at `GET /api/v1/kernel/shares/kinds`.
    #[schema(example = "viewer")]
    pub relation: String,
    /// When the share ends; `null`: until revoked.
    pub expires_at: Option<Timestamp>,
    /// Who shared it.
    pub granted_by: Uuid,
    pub created_at: Timestamp,
}

impl From<ShareRow> for Share {
    fn from(row: ShareRow) -> Self {
        Share {
            id: row.id,
            object_kind: row.object_kind,
            object_id: row.object_id,
            subject_kind: row.subject_kind,
            subject_id: row.subject_id,
            relation: row.relation,
            expires_at: row.expires_at,
            granted_by: row.granted_by,
            created_at: row.created_at,
        }
    }
}

/// What to share.
#[derive(Debug, Clone)]
pub(crate) struct NewShare {
    pub object_kind: String,
    pub object_id: Uuid,
    pub subject_kind: String,
    pub subject_id: Uuid,
    pub relation: String,
    pub expires_at: Option<Timestamp>,
}

/// One registered kind: its declaration, how to find a record's unit and owner, and the module.
type Entry = (ShareKind, Arc<dyn ShareTarget>, &'static str);

/// Registry of shareable kinds (`StartContext::shareable`). Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct Shareables {
    entries: Arc<RwLock<BTreeMap<&'static str, Entry>>>,
}

fn is_relation_name(name: &str) -> bool {
    (1..=50).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

impl Shareables {
    /// Registers kind `kind` of module `module`. Its relations' permissions must be declared (in `catalog`).
    pub(crate) fn register(
        &self,
        module: &'static str,
        kind: ShareKind,
        target: Arc<dyn ShareTarget>,
        catalog: &crate::access::PermissionCatalog,
    ) -> Result<(), Error> {
        let name = kind.name();
        let invalid = |why: String| Err(Error::internal(format!("shareable kind `{name}`: {why}")));
        if !name.starts_with(&format!("{module}.")) {
            return invalid(format!("must be named `{module}.<kind>`"));
        }
        if kind.relations().is_empty() {
            return invalid("declares no relation".to_owned());
        }
        let mut permissions = vec![kind.manage()];
        // Guard ([`ShareKind::guarded_by`]) cũng phải là permission đã khai: tên sai thì khởi động báo lỗi, không im lặng
        // chặn mọi người không phải chủ.
        permissions.extend(kind.guard());
        for (index, relation) in kind.relations().iter().enumerate() {
            if !is_relation_name(relation.name()) {
                return invalid(format!(
                    "relation `{}` must be 1 to 50 lowercase letters or `_`",
                    relation.name()
                ));
            }
            if kind.relations()[..index].iter().any(|other| other.name() == relation.name()) {
                return invalid(format!("relation `{}` is declared twice", relation.name()));
            }
            if relation.permissions().is_empty() {
                return invalid(format!("relation `{}` gives no permission", relation.name()));
            }
            permissions.extend(relation.permissions().iter().copied());
        }
        if let Some(unknown) = permissions.iter().find(|p| !catalog.contains(p.name())) {
            return invalid(format!(
                "permission `{}` is not declared by any module (`Manifest::permissions`)",
                unknown.name()
            ));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.contains_key(name) {
            return invalid("is registered twice".to_owned());
        }
        entries.insert(name, (kind, target, module));
        Ok(())
    }

    fn get(&self, name: &str) -> Option<Entry> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    /// Every registered kind, by name.
    pub(crate) fn all(&self) -> Vec<ShareKind> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.values().map(|(kind, _, _)| *kind).collect()
    }
}

fn kind_unknown(kind: &str) -> Error {
    Error::not_found(
        "kernel.share_kind_unknown",
        "Records of kind `{kind}` cannot be shared. See `GET /api/v1/kernel/shares/kinds` for the kinds \
         that can.",
    )
    .with_param("kind", kind.to_owned())
}

fn object_not_found(kind: &str, id: Uuid) -> Error {
    Error::not_found("kernel.share_object_not_found", "There is no `{kind}` record `{id}` for you.")
        .with_param("kind", kind.to_owned())
        .with_param("id", id)
}

fn share_not_found() -> Error {
    Error::not_found(
        "kernel.share_not_found",
        "There is no share with this id that you can manage.",
    )
}

fn escalation(permission: &Permission) -> Error {
    Error::forbidden(
        "kernel.share_escalation",
        "You cannot share access you do not have yourself: you lack `{permission}` on this record. \
         Choose a relation that gives only permissions you hold on it.",
    )
    .with_param("permission", permission.name())
}

fn guard_missing(kind: &ShareKind, permission: &Permission) -> Error {
    Error::forbidden(
        "kernel.share_guard_missing",
        "To share a `{kind}` record that is not yours you need `{permission}`: what you share would show more than \
         you may see yourself.",
    )
    .with_param("kind", kind.name())
    .with_param("permission", permission.name())
}

/// A kind with a guard ([`ShareKind::guarded_by`]) lets only the owner of the record, or someone holding the guard
/// permission, share it or choose it for an API key. A step-up requirement of the permission stays its own error.
fn require_guard(
    principal: &Principal,
    kind: &ShareKind,
    target: crate::access::OrgTarget,
) -> Result<(), Error> {
    let Some(guard) = kind.guard() else { return Ok(()) };
    if target.owner == Some(principal.user_id()) {
        return Ok(());
    }
    if !principal.has(&guard) {
        return Err(guard_missing(kind, &guard));
    }
    principal.require(&guard)
}

/// The records an API key "for selected records only" will reach, checked against its owner's access by
/// [`Shares::prepare_for_key`]; written by [`Shares::grant_to_key`] in the key's transaction.
#[derive(Debug, Clone, Default)]
pub struct KeyShares(Vec<(ShareKind, Uuid, &'static str)>);

impl KeyShares {
    /// How many records were chosen.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no record was chosen.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Grants and revokes record shares; modules get it with `context.require::<Shares>()`. Cheap to clone.
#[derive(Clone)]
pub struct Shares {
    kinds: Shareables,
    outbox: Outbox,
}

impl Shares {
    pub(crate) fn new(kinds: Shareables, outbox: Outbox) -> Self {
        Shares { kinds, outbox }
    }

    pub(crate) fn kinds(&self) -> &Shareables {
        &self.kinds
    }

    // Bản ghi `id` của loại `kind`: không có → 404 như không có. Lỗi khác (database…) giữ nguyên.
    async fn locate(
        &self,
        tenant: &TenantContext,
        kind: &ShareKind,
        id: Uuid,
    ) -> Result<crate::access::OrgTarget, Error> {
        let (_, target, _) =
            self.kinds.get(kind.name()).ok_or_else(|| kind_unknown(kind.name()))?;
        target.target(tenant, id).await?.ok_or_else(|| object_not_found(kind.name(), id))
    }

    // Người gọi tự với tới bản ghi bằng PHẠM VI của mình (không nhờ chia sẻ) với `permission`. Chỉ người như vậy
    // quản lý chia sẻ và trao quyền: người được chia (kể cả `editor`, kể cả chia có hạn) không chia tiếp, không tự gia
    // hạn, không thu hồi chia sẻ của người khác. Key chỉ bản ghi đã chọn bị đóng ở đường này.
    // Theo luật GHI (`check_write`): đổi ai được vào bản ghi là ghi lên bản ghi — không thì người giữ `own` ở A tự chia
    // `editor` cho mình (hay người khác) để sửa bản ghi của mình nằm ngoài nhánh A, điều `require_write_at` chặn.
    async fn holds(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &Permission,
        target: crate::access::OrgTarget,
    ) -> Result<bool, Error> {
        // `read_latest()`: kết quả quyết định một lần ghi (trao / thu hồi chia sẻ). Bản sao đọc trễ còn thấy nút của
        // bản ghi nằm trong nhánh người gọi sau khi nút đã chuyển đi, và cho người đã mất phạm vi chia sẻ tiếp.
        let latest = tenant.db().read_latest();
        Ok(principal.check_write(&latest, permission, target).await? == Decision::Allow)
    }

    // Quản lý chia sẻ của bản ghi: permission quản lý của loại (thiếu → 403 trước khi tra bản ghi, nên không lộ bản
    // ghi nào tồn tại), rồi bản ghi phải có và nằm trong phạm vi của người gọi (không → 404 như không có).
    async fn require_manage(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &ShareKind,
        id: Uuid,
    ) -> Result<crate::access::OrgTarget, Error> {
        principal.require(&kind.manage())?;
        let target = self.locate(tenant, kind, id).await?;
        if !self.holds(tenant, principal, &kind.manage(), target).await? {
            return Err(object_not_found(kind.name(), id));
        }
        Ok(target)
    }

    // Không trao quyền mình không có: người chia sẻ (hay chủ key) phải tự có mọi permission của quan hệ trên bản ghi.
    async fn require_relation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: crate::access::OrgTarget,
        relation: &crate::access::ShareRelation,
    ) -> Result<(), Error> {
        for permission in relation.permissions() {
            if !self.holds(tenant, principal, permission, target).await? {
                return Err(escalation(permission));
            }
        }
        Ok(())
    }

    /// Every permission given by a relation of a shareable kind, or needed to manage one, by name: what an API
    /// key "for selected records only" is closed to outside the records shared with it.
    pub fn shared_permissions(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for kind in self.kinds.all() {
            let relations =
                kind.relations().iter().flat_map(|relation| relation.permissions().iter());
            for permission in relations.chain(std::iter::once(&kind.manage())) {
                let name = permission.name().to_owned();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names.sort();
        names
    }

    /// Shares a record: returns the share and whether it is new (sharing again with the same subject and relation
    /// only sets the new expiry).
    pub(crate) async fn grant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewShare,
    ) -> Result<(Share, bool), Error> {
        let mut problems = Vec::new();
        let subject = match ShareSubject::parse(&input.subject_kind, input.subject_id) {
            Some(ShareSubject::ApiKey(_)) | None => {
                problems.push(FieldError::new(
                    "subject_kind",
                    "invalid",
                    "must be `user`, `role` or `org`; an API key gets its records when it is created",
                ));
                None
            }
            Some(subject) => Some(subject),
        };
        let now = Timestamp::now();
        if input.expires_at.is_some_and(|at| at <= now) {
            problems.push(FieldError::new("expires_at", "past", "must be in the future"));
        }
        let kind = self.kinds.get(&input.object_kind).map(|(kind, _, _)| kind);
        let relation = match kind {
            None => {
                problems.push(FieldError::new(
                    "object_kind",
                    "kind_unknown",
                    "is a record kind that cannot be shared",
                ));
                None
            }
            Some(kind) => {
                let relation = kind.relation(&input.relation);
                if relation.is_none() {
                    let names: Vec<&str> = kind.relations().iter().map(|r| r.name()).collect();
                    problems.push(
                        FieldError::new("relation", "invalid", "must be one of {relations}")
                            .with_param("relations", names.join(", ")),
                    );
                }
                relation
            }
        };
        let (Some(kind), Some(subject), Some(relation), true) =
            (kind, subject, relation, problems.is_empty())
        else {
            return Err(Error::validation(problems));
        };
        let target = self.require_manage(tenant, principal, &kind, input.object_id).await?;
        require_guard(principal, &kind, target)?;
        self.require_relation(tenant, principal, target, relation).await?;
        // Chia sẻ permission nhạy cảm (`destructive` / `money` / `sensitive_data` / khách đánh dấu) là trao nó: vừa xác
        // nhận lại (step-up).
        if let Some(permission) =
            relation.permissions().iter().find(|p| principal.is_sensitive_to_give(p))
        {
            principal.require_fresh(permission)?;
        }
        // Quyền tạm (role đang kích hoạt, membership có điều kiện IP / giờ) không tự kéo dài bằng chia sẻ cho chính
        // mình, role mình giữ hay nút của mình: hạn chia sẻ không vượt hạn kích hoạt; có điều kiện thì không chia.
        let mut expires_at = input.expires_at;
        if principal.is_own_subject(&subject) {
            match principal.self_share() {
                crate::access::SelfShare::Free => {}
                crate::access::SelfShare::Until(until) => {
                    expires_at = Some(expires_at.map_or(until, |at| Ord::min(at, until)));
                }
                crate::access::SelfShare::Refused => {
                    return Err(Error::forbidden(
                        "kernel.share_self_temporary",
                        "Part of your permissions holds only from some addresses or at some hours; you cannot \
                         share a record with yourself, a role you hold or a unit of yours. Ask someone else \
                         to share it.",
                    ));
                }
            }
        }
        // Nút chỉ kiểm sau khi biết người gọi quản lý được bản ghi: không dò được nút nào có trong cây.
        // `read_latest()`: nút vừa tạo phải chia được ngay (bản sao đọc trễ chưa thấy nó).
        if let ShareSubject::Org(org) = subject
            && !OrgTree::contains(&tenant.db().read_latest(), tenant.id(), org).await?
        {
            return Err(Error::validation(vec![FieldError::new(
                "subject_id",
                "unknown",
                "is not an organization unit of this tenant",
            )]));
        }
        let transaction = tenant.db().begin_write().await?;
        let (share, created) = upsert(
            &transaction,
            tenant,
            &kind,
            input.object_id,
            subject,
            relation.name(),
            expires_at,
            principal.user_id(),
        )
        .await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("{}:{}", kind.name(), input.object_id)),
                &Granted(changed(&share)),
            )
            .await?;
        transaction.commit().await?;
        Ok((share, created))
    }

    /// Revokes share `id` (the caller must manage the shared record's shares). A share the caller cannot manage
    /// answers like one that does not exist.
    pub(crate) async fn revoke(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        // `read_latest()`: thu hồi ngay sau khi chia sẻ (bản sao đọc có thể chưa thấy chia sẻ vừa ghi → 404).
        let row = tenant
            .db()
            .read_latest()
            .find::<ShareRow>()
            .filter(ShareRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(share_not_found)?;
        let kind = self
            .kinds
            .get(&row.object_kind)
            .map(|(kind, _, _)| kind)
            .ok_or_else(share_not_found)?;
        match self.require_manage(tenant, principal, &kind, row.object_id).await {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    crate::error::ErrorKind::NotFound | crate::error::ErrorKind::Forbidden
                ) =>
            {
                return Err(share_not_found());
            }
            Err(error) => return Err(error),
        }
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction.delete::<ShareRow>().filter(ShareRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            return Err(share_not_found());
        }
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("{}:{}", row.object_kind, row.object_id)),
                &Revoked(changed(&Share::from(row))),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// One page of the shares of record `kind` / `id`, newest first by default (expired ones included until
    /// revoked, so they can be renewed or cleaned up).
    pub(crate) async fn page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Share>, Error> {
        let declared =
            self.kinds.get(kind).map(|(kind, _, _)| kind).ok_or_else(|| kind_unknown(kind))?;
        self.require_manage(tenant, principal, &declared, id).await?;
        let rows = tenant
            .db()
            .read()
            .find::<ShareRow>()
            .filter(ShareRow::OBJECT_KIND.eq(kind.to_owned()))
            .filter(ShareRow::OBJECT_ID.eq(id))
            .page(ShareRow::ID, page)
            .await?;
        Ok(rows.map(Share::from))
    }

    /// Checks the records `records` (`(kind, id, relation)`) an API key "for selected records only" will reach:
    /// the key's owner `owner` must be able to share each one with that relation (through their own scope).
    /// Problems are reported together, on fields `records[<index>]`.
    pub async fn prepare_for_key(
        &self,
        tenant: &TenantContext,
        owner: &Principal,
        records: &[(String, Uuid, String)],
    ) -> Result<KeyShares, Error> {
        let mut problems = Vec::new();
        let mut chosen = Vec::with_capacity(records.len());
        for (index, (kind, id, relation)) in records.iter().enumerate() {
            let field = format!("records[{index}]");
            let Some((declared, _, _)) = self.kinds.get(kind) else {
                problems.push(FieldError::new(
                    &field,
                    "kind_unknown",
                    "is a record kind that cannot be shared",
                ));
                continue;
            };
            let Some(relation) = declared.relation(relation) else {
                problems.push(FieldError::new(
                    &field,
                    "relation_unknown",
                    "names a relation the kind does not have",
                ));
                continue;
            };
            let allowed = match self.require_manage(tenant, owner, &declared, *id).await {
                Ok(target) => match match require_guard(owner, &declared, target) {
                    Ok(()) => self.require_relation(tenant, owner, target, relation).await,
                    Err(error) => Err(error),
                } {
                    Ok(()) => true,
                    Err(error) if error.kind() == crate::error::ErrorKind::Forbidden => false,
                    Err(error) => return Err(error),
                },
                Err(error)
                    if matches!(
                        error.kind(),
                        crate::error::ErrorKind::NotFound | crate::error::ErrorKind::Forbidden
                    ) =>
                {
                    false
                }
                Err(error) => return Err(error),
            };
            if !allowed {
                problems.push(FieldError::new(
                    &field,
                    "not_shareable",
                    "is a record you cannot share with this relation (missing, or beyond your own access)",
                ));
                continue;
            }
            if !chosen.iter().any(|(k, i, r): &(ShareKind, Uuid, &str)| {
                k.name() == declared.name() && i == id && *r == relation.name()
            }) {
                chosen.push((declared, *id, relation.name()));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(KeyShares(chosen))
    }

    /// Writes the records of API key `key` (from [`prepare_for_key`](Self::prepare_for_key)) in the key's write
    /// transaction, until `expires_at` (the key's expiry).
    pub async fn grant_to_key(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        key: Uuid,
        granted_by: &Principal,
        shares: &KeyShares,
        expires_at: Option<Timestamp>,
    ) -> Result<(), Error> {
        for (kind, id, relation) in &shares.0 {
            let (share, _) = upsert(
                transaction,
                tenant,
                kind,
                *id,
                ShareSubject::ApiKey(key),
                relation,
                expires_at,
                granted_by.user_id(),
            )
            .await?;
            self.outbox
                .record(
                    transaction,
                    tenant,
                    Actor::from(granted_by),
                    Some(format!("{}:{id}", kind.name())),
                    &Granted(changed(&share)),
                )
                .await?;
        }
        Ok(())
    }

    /// The records shared with API key `key`, as `(kind, id, relation)`, by kind then id.
    pub async fn of_key(
        &self,
        tenant: &TenantContext,
        key: Uuid,
    ) -> Result<Vec<(String, Uuid, String)>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<ShareRow>()
            .filter(ShareRow::SUBJECT_KIND.eq("api_key".to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(key))
            .all()
            .await?;
        let mut records: Vec<_> =
            rows.into_iter().map(|row| (row.object_kind, row.object_id, row.relation)).collect();
        records.sort();
        Ok(records)
    }

    /// Removes every share of record `id` of kind `kind` (call it in the transaction that deletes the record).
    pub async fn forget_object(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        kind: &ShareKind,
        id: Uuid,
    ) -> Result<(), Error> {
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::OBJECT_KIND.eq(kind.name().to_owned()))
            .filter(ShareRow::OBJECT_ID.eq(id))
            .exec()
            .await?;
        Ok(())
    }

    /// Shortens every share to subject `subject` so it ends at `until` at the latest (an API key replaced by a
    /// rotation: its records end with it).
    pub async fn expire_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
        until: Timestamp,
    ) -> Result<(), Error> {
        transaction
            .update::<ShareRow>()
            .set(ShareRow::EXPIRES_AT, Some(until))
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .filter(
                crate::db::Cond::any()
                    .with(ShareRow::EXPIRES_AT.is_null())
                    .with(ShareRow::EXPIRES_AT.gt(Some(until))),
            )
            .exec()
            .await?;
        Ok(())
    }

    /// Removes every share to subject `subject` (a deleted user, role, unit or API key).
    pub async fn forget_subject(
        transaction: &crate::db::TenantTx,
        _tenant: &TenantContext,
        subject: ShareSubject,
    ) -> Result<(), Error> {
        transaction
            .delete::<ShareRow>()
            .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
            .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
            .exec()
            .await?;
        Ok(())
    }
}

fn changed(share: &Share) -> ShareChanged {
    ShareChanged {
        object_kind: share.object_kind.clone(),
        object_id: share.object_id,
        subject_kind: share.subject_kind.clone(),
        subject_id: share.subject_id,
        relation: share.relation.clone(),
        expires_at: share.expires_at,
    }
}

// Một dòng cho (bản ghi, chủ thể, quan hệ): chia lại thì chỉ đổi hạn và người chia. Đọc rồi ghi trong CÙNG transaction
// ghi (SQLite: một bên ghi; Postgres: hai lệnh cùng lúc thì bên sau gặp khoá duy nhất và nhận 409, gửi lại là xong).
#[allow(clippy::too_many_arguments)]
async fn upsert(
    transaction: &crate::db::TenantTx,
    tenant: &TenantContext,
    kind: &ShareKind,
    object: Uuid,
    subject: ShareSubject,
    relation: &str,
    expires_at: Option<Timestamp>,
    granted_by: Uuid,
) -> Result<(Share, bool), Error> {
    let existing = transaction
        .find::<ShareRow>()
        .filter(ShareRow::OBJECT_KIND.eq(kind.name().to_owned()))
        .filter(ShareRow::OBJECT_ID.eq(object))
        .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
        .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
        .filter(ShareRow::RELATION.eq(relation.to_owned()))
        .one()
        .await?;
    if let Some(mut row) = existing {
        transaction
            .update::<ShareRow>()
            .set(ShareRow::EXPIRES_AT, expires_at)
            .set(ShareRow::GRANTED_BY, granted_by)
            .filter(ShareRow::ID.eq(row.id))
            .exec()
            .await?;
        row.expires_at = expires_at;
        row.granted_by = granted_by;
        return Ok((Share::from(row), false));
    }
    let row = ShareRow {
        id: Uuid::now_v7(),
        tenant_id: crate::db::TenantKey::new(tenant.id()),
        object_kind: kind.name().to_owned(),
        object_id: object,
        subject_kind: subject.kind().to_owned(),
        subject_id: subject.id(),
        relation: relation.to_owned(),
        expires_at,
        granted_by,
        created_at: Timestamp::now(),
    };
    // Hai lượt chia cùng lúc (Postgres; SQLite ghi tuần tự): lượt sau chạm unique index — trả `kernel.share_busy`
    // (409, gửi lại là xong) thay vì lỗi nội bộ.
    match transaction.insert(row.clone()).exec().await {
        Ok(_) => Ok((Share::from(row), true)),
        Err(error) if crate::db::is_unique_violation(&error) => Err(Error::conflict(
            "kernel.share_busy",
            "This record was being shared with the same subject at the same moment. Send the request again.",
        )
        .with_source(error)),
        Err(error) => Err(error),
    }
}
