//! Record shares: one-step relations between a record and a person, a role, an organization unit or
//! an API key, like sharing a file in Google Drive.
//!
//! - A module declares, for one kind of its records, the relations a share can carry and the permissions each
//!   relation gives on that record ([`ShareKind`], e.g. `viewer` → `notes.read`; `editor` → `notes.read`,
//!   `notes.write`), and registers it with `StartContext::shareable` together with a [`ShareTarget`] (how to find
//!   the record's unit and owner).
//! - A share widens **which records** a permission reaches; it never adds a permission. The receiver must hold
//!   the permission somewhere (any depth, even `own`) — like Salesforce, where the profile gives the object
//!   permission and sharing gives the records. So `permission_denied` stays the answer to a caller without the
//!   permission, and a share cannot hand out a permission a role bans (deny wins) or the tenant's guardrail
//!   forbids.
//! - An API key created "for selected records only" ([`Principal::with_record_fence`]) reaches, for every kind
//!   that declares shares, only the records shared with the key (subject `api_key`) — and only those its owner
//!   still reaches. A key with a unit fence keeps that fence on shared records too.
//! - One description of the rule for both paths: [`Principal::check_on`] for one record,
//!   [`Principal::scope_on`] for a list (an indexed subquery on `kernel_shares`, the same on SQLite and Postgres).

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, SelectStatement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::decision::Purpose;
use super::{Decision, Grants, OrgTarget, Permission, Principal, org_out_of_scope, who_lacks};
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use crate::time::Timestamp;

mod kinds;

pub use kinds::{RecordAccess, ShareKind, ShareRelation, ShareSubject, ShareTarget};

/// The part of a [`Principal`] shares look at, set by the authenticator.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Sharing {
    /// Roles the caller holds (shares to a role).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    roles: Vec<Uuid>,
    /// API key "for selected records only": reaches only records shared with the key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    record_fence: bool,
    /// With `record_fence`: every permission of a shareable kind. The paths that do not look at shares (`check`,
    /// `scope`, `require_at`…) refuse these, so a forgotten `*_on` call fails closed instead of opening the fence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fenced: Vec<String>,
    /// Part of the caller's permissions ends at this moment (an activated eligible role): a share the caller gives
    /// to themselves, a role they hold or a unit of theirs ends no later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    temporary_until: Option<Timestamp>,
    /// Part of the caller's permissions holds only from some addresses or at some hours (conditions on a
    /// membership): the caller gives no share to themselves, a role they hold or a unit of theirs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    conditional: bool,
    /// With temporary access: every role and unit of the caller's memberships, in force now or not (a role waiting
    /// for MFA, another eligible role, a membership whose conditions do not hold now) — all count as "themselves".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    own_roles: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    own_units: Vec<Uuid>,
}

/// What a caller with temporary permissions may give to themselves by sharing a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelfShare {
    /// No limit.
    Free,
    /// A share to themselves ends no later than this.
    Until(Timestamp),
    /// No share to themselves.
    Refused,
}

impl Principal {
    /// The roles the caller holds, so shares to a role apply (the authenticator sets them).
    pub fn with_roles(mut self, roles: impl IntoIterator<Item = Uuid>) -> Self {
        // Mỗi role một lần: role trùng thành người nhận trùng (nhánh trùng ở luồng đồng bộ, cùng chia sẻ trả hai lần).
        let mut roles: Vec<Uuid> = roles.into_iter().collect();
        roles.sort_unstable();
        roles.dedup();
        self.sharing.roles = roles;
        self
    }

    /// Marks permissions that do not last (the authenticator sets it): `until` — the earliest end of an activated
    /// eligible role the caller holds now; `conditional` — a membership with address or hour conditions gives some of
    /// them. Sharing a record with themselves then cannot outlive them: a share to the caller, a role they hold or a
    /// unit of theirs ends at `until`, and is refused when `conditional`. `own_roles` / `own_units`: every role and
    /// unit of the caller's memberships, also those not in force now (a share to them would reach the caller later).
    #[must_use]
    pub fn with_temporary_access(
        mut self,
        until: Option<Timestamp>,
        conditional: bool,
        own_roles: impl IntoIterator<Item = Uuid>,
        own_units: impl IntoIterator<Item = Uuid>,
    ) -> Self {
        self.sharing.temporary_until = until;
        self.sharing.conditional = conditional;
        if until.is_some() || conditional {
            self.sharing.own_roles = own_roles.into_iter().collect();
            self.sharing.own_units = own_units.into_iter().collect();
        }
        self
    }

    /// How far the caller may share a record with themselves ([`with_temporary_access`](Self::with_temporary_access)).
    /// Whether a share to `subject` reaches the caller: themselves, a role or unit they hold now, or — with temporary
    /// access — any role or unit of their memberships ([`with_temporary_access`](Self::with_temporary_access)).
    pub(crate) fn is_own_subject(&self, subject: &ShareSubject) -> bool {
        self.share_subjects().contains(subject)
            || match subject {
                ShareSubject::Role(role) => self.sharing.own_roles.contains(role),
                ShareSubject::Org(org) => self.sharing.own_units.contains(&org.as_uuid()),
                _ => false,
            }
    }

    /// The earliest end of the temporary access the caller holds now ([`with_temporary_access`](Self::with_temporary_access));
    /// `None`: no temporary access.
    pub(crate) fn temporary_until(&self) -> Option<Timestamp> {
        self.sharing.temporary_until
    }

    pub(crate) fn self_share(&self) -> SelfShare {
        if self.sharing.conditional {
            SelfShare::Refused
        } else if let Some(until) = self.sharing.temporary_until {
            SelfShare::Until(until)
        } else {
            SelfShare::Free
        }
    }

    /// The roles set by [`with_roles`](Self::with_roles).
    pub fn roles(&self) -> &[Uuid] {
        &self.sharing.roles
    }

    /// Marks an API key "for selected records only": on every kind that declares shares, the key reaches only
    /// the records shared with it (`ShareSubject::ApiKey`), within what its owner reaches. `permissions` are the
    /// permissions of every shareable kind (`Shares::shared_permissions`): through the paths that ignore shares
    /// (`check`, `scope`, `require_at`…) the key gets none of their records — it fails closed.
    pub fn with_record_fence(mut self, permissions: impl IntoIterator<Item = String>) -> Self {
        self.sharing.record_fence = true;
        self.sharing.fenced = permissions.into_iter().collect();
        self
    }

    /// Whether `permission` is closed to the caller on the paths that ignore shares (an API key for selected
    /// records, and `permission` belongs to a shareable kind).
    pub(crate) fn fenced_out(&self, permission: &Permission) -> bool {
        self.has_record_fence() && self.sharing.fenced.iter().any(|name| name == permission.name())
    }

    /// Whether this caller, narrowed from `other`, still gets every share `other` got: the same roles, no tighter
    /// "selected records only" fence. What limits the shares a caller GIVES (their own roles and units) does not count.
    pub(super) fn keeps_shares_of(&self, other: &Principal) -> bool {
        self.sharing.roles == other.sharing.roles
            && self.sharing.record_fence == other.sharing.record_fence
            && self.sharing.fenced == other.sharing.fenced
    }

    /// Narrows what shares see of the caller (a snapshot checked again, [`PrincipalSnapshot::recheck`](super::PrincipalSnapshot::recheck))
    /// to what `current` (the same person now) also holds: only the roles both hold, the earlier end and the
    /// conditions of temporary access of either.
    pub(crate) fn narrow_sharing_to(&mut self, current: &Principal) {
        let now = &current.sharing;
        // Role bị gỡ khỏi người đó thì bản ghi chia sẻ cho role đó không còn tới job.
        self.sharing.roles.retain(|role| now.roles.contains(role));
        self.sharing.temporary_until = match (self.sharing.temporary_until, now.temporary_until) {
            (Some(a), Some(b)) => Some(std::cmp::Ord::min(a, b)),
            (a, b) => a.or(b),
        };
        self.sharing.conditional |= now.conditional;
        // "Chính mình" rộng hơn thì chặt hơn (chia sẻ cho chính mình bị giới hạn): lấy hợp.
        for role in &now.own_roles {
            if !self.sharing.own_roles.contains(role) {
                self.sharing.own_roles.push(*role);
            }
        }
        for unit in &now.own_units {
            if !self.sharing.own_units.contains(unit) {
                self.sharing.own_units.push(*unit);
            }
        }
    }

    /// Keeps the record fence of `limit` (a snapshot the caller is bounded by, e.g. an automation rule saved
    /// through an API key for selected records).
    pub(super) fn keep_record_fence_of(&mut self, limit: &Principal) {
        if limit.sharing.record_fence {
            self.sharing.record_fence = true;
            for name in &limit.sharing.fenced {
                if !self.sharing.fenced.contains(name) {
                    self.sharing.fenced.push(name.clone());
                }
            }
        }
    }

    /// Whether the caller is an API key "for selected records only".
    pub fn has_record_fence(&self) -> bool {
        self.sharing.record_fence && self.api_key_id().is_some()
    }

    /// Who the caller is for shares: themselves, their roles and the units of their memberships (the nodes of
    /// their grants; every permission held means a membership at the root).
    pub(crate) fn share_subjects(&self) -> Vec<ShareSubject> {
        let mut subjects = vec![ShareSubject::User(self.user_id())];
        subjects.extend(self.sharing.roles.iter().map(|role| ShareSubject::Role(*role)));
        let mut units: Vec<OrgId> = match &self.grants {
            Grants::All => vec![root_of(self.tenant_id())],
            Grants::Only(map) => map.values().flatten().map(|grant| grant.org).collect(),
        };
        units.sort_by_key(OrgId::as_uuid);
        units.dedup();
        subjects.extend(units.into_iter().map(ShareSubject::Org));
        subjects
    }

    /// The single decision for READING one shareable record `id` of kind `kind`, whose unit and owner are `target`:
    /// like [`check`](Self::check), plus the shares of the record (and, for an API key for selected records, only
    /// what is shared with the key).
    #[autoxide_macros::unstable_pub]
    pub async fn check_on<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        kind: &ShareKind,
        id: Uuid,
        target: OrgTarget,
    ) -> Result<Decision, Error> {
        self.decide_on(db, permission.as_ref(), (kind, id), target, Purpose::Read).await
    }

    /// How the caller READS one shareable record `id` of kind `kind` (unit and owner `target`) with `permission`:
    /// [`RecordAccess::Share`] when the record is shared with them (or, for an API key for selected records, with the
    /// key), even if their own permissions also reach it; [`RecordAccess::Scope`] when only their own permissions at
    /// the record's unit reach it; `None` when they may not read it — the same decision as
    /// [`check_on`](Self::check_on). A module uses it to treat a reader the record was shared with as its owner chose,
    /// e.g. show fields it hides from people who only reach it by scope without a further permission.
    #[autoxide_macros::unstable_pub]
    pub async fn access_on<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        kind: &ShareKind,
        id: Uuid,
        target: OrgTarget,
    ) -> Result<Option<RecordAccess>, Error> {
        let permission = permission.as_ref();
        let source = self.source_on(db, permission, (kind, id), target).await?.ok().flatten();
        // Chia sẻ thắng phạm vi: người vừa có phạm vi vừa được chia sẻ được đối xử như người chủ bản ghi chọn (thấy
        // bản đủ). Chỉ ở đây, không ở `source_on`: `check_on` / `require_on` chỉ cần "được hay không", khỏi tốn câu.
        // Bản ghi phạm vi phủ đã nằm trong rào nhánh của key (`Reach::covers` áp rào), nên không kiểm rào lại.
        if source == Some(RecordAccess::Scope) {
            let relations = kind.relations_giving(permission);
            let db = &crate::db::Via::of(db);
            if !relations.is_empty()
                && is_shared(db, self.tenant_id(), kind, id, &relations, &self.share_subjects())
                    .await?
            {
                return Ok(Some(RecordAccess::Share));
            }
        }
        Ok(source)
    }

    /// [`access_on`](Self::access_on) for a page of records of one kind at once, each given as `(id, target)`: the
    /// answer for each record, in the same order, with a fixed number of queries for the whole page whatever its
    /// units and owners (the scope, the fence and the shares of all of them at once), not one per record. The same
    /// decision as calling `access_on` for each.
    #[autoxide_macros::unstable_pub]
    pub async fn access_on_many<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        kind: &ShareKind,
        records: &[(Uuid, OrgTarget)],
    ) -> Result<Vec<Option<RecordAccess>>, Error> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let permission = permission.as_ref();
        let db = &crate::db::Via::of(db);
        let mut sources: Option<Vec<Option<RecordAccess>>> = None;
        // Lệnh đã duyệt: mỗi người đứng sau đều phải với tới bản ghi; nguồn là của người gọi.
        for who in self.behind() {
            let theirs = who.sources_of(db, permission, kind, records).await?;
            sources = Some(match sources {
                None => theirs,
                Some(first) => {
                    first.into_iter().zip(theirs).map(|(first, theirs)| theirs.and(first)).collect()
                }
            });
        }
        Ok(sources.unwrap_or_default())
    }

    // `access_on_many` cho riêng người này.
    async fn sources_of(
        &self,
        db: &crate::db::Via<'_>,
        permission: &Permission,
        kind: &ShareKind,
        records: &[(Uuid, OrgTarget)],
    ) -> Result<Vec<Option<RecordAccess>>, Error> {
        let Some(reach) = self.reach(permission) else { return Ok(vec![None; records.len()]) };
        self.fresh_for(permission)?;
        let relations = kind.relations_giving(permission);
        let tenant = self.tenant_id();
        // Phạm vi: một lần tra cho cả trang (`Reach::covers_read_many`), không một lần mỗi nút / chủ.
        let targets: Vec<OrgTarget> = records.iter().map(|(_, target)| *target).collect();
        let mut sources: Vec<Option<RecordAccess>> = reach
            .covers_read_many(db, &targets)
            .await?
            .into_iter()
            .map(|yes| yes.then_some(RecordAccess::Scope))
            .collect();
        // Chia sẻ: một câu cho mọi bản ghi của trang — cả bản ghi phạm vi đã phủ, vì chia sẻ thắng phạm vi (như
        // `access_on`).
        let all: Vec<Uuid> = records.iter().map(|(id, _)| *id).collect();
        if !relations.is_empty() {
            let shared =
                shared_object_ids(db, tenant, kind, &all, &relations, &self.share_subjects())
                    .await?;
            // Rào nhánh của key: một câu cho mọi nút của các bản ghi được chia.
            let inside = match self.fence() {
                Some(fence) => {
                    let mut orgs: Vec<OrgId> = records
                        .iter()
                        .zip(&sources)
                        .filter(|((id, _), source)| source.is_none() && shared.contains(id))
                        .map(|((_, target), _)| target.org)
                        .collect();
                    orgs.sort_unstable_by_key(OrgId::as_uuid);
                    orgs.dedup();
                    Some(super::branch::within_many(db, tenant, &orgs, &[fence]).await?)
                }
                None => None,
            };
            for ((id, target), source) in records.iter().zip(sources.iter_mut()) {
                if !shared.contains(id) {
                    continue;
                }
                // Phạm vi đã phủ: đã trong rào nhánh (`covers_read_many` áp rào).
                let allowed = source.is_some()
                    || inside.as_ref().is_none_or(|inside| inside.contains(&target.org));
                *source = allowed.then_some(RecordAccess::Share);
            }
        }
        // Key chỉ bản ghi đã chọn: chỉ bản ghi chia cho key, và khi đó nguồn là chia sẻ (như `access_on`).
        if self.has_record_fence() {
            let allowed: Vec<Uuid> = records
                .iter()
                .zip(&sources)
                .filter(|(_, source)| source.is_some())
                .map(|((id, _), _)| *id)
                .collect();
            let key: Vec<ShareSubject> =
                self.api_key_id().map(ShareSubject::ApiKey).into_iter().collect();
            let keyed = if allowed.is_empty() || relations.is_empty() {
                std::collections::HashSet::new()
            } else {
                shared_object_ids(db, tenant, kind, &allowed, &relations, &key).await?
            };
            for ((id, _), source) in records.iter().zip(sources.iter_mut()) {
                if source.is_some() {
                    *source = keyed.contains(id).then_some(RecordAccess::Share);
                }
            }
        }
        Ok(sources)
    }

    // `check_on` cho đọc hay ghi: `purpose` chỉ đổi phần theo grant (độ sâu `own`, `Reach::covers`); chia sẻ mở bản
    // ghi theo quan hệ đã khai như nhau ở cả hai đường.
    async fn decide_on<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        record: (&ShareKind, Uuid),
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<Decision, Error> {
        // Lệnh đã duyệt: hỏi riêng từng người đứng sau. Phần chung của hai người không nói được "bản ghi này được chia sẻ cho
        // ai": agent tới bản ghi nhờ chia sẻ, người duyệt tới nhờ phạm vi (hay ngược lại) đều là được.
        for who in self.behind() {
            let decision =
                decision_of(&who.source_alone(db, permission, record, target, purpose).await?);
            if decision != Decision::Allow {
                return Ok(decision);
            }
        }
        Ok(Decision::Allow)
    }

    // Nguồn quyền ĐỌC của người gọi, khi mọi người đứng sau lệnh đều với tới bản ghi.
    async fn source_on<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        record: (&ShareKind, Uuid),
        target: OrgTarget,
    ) -> Result<Result<Option<RecordAccess>, Decision>, Error> {
        let mut first = None;
        for who in self.behind() {
            let source = who.source_alone(db, permission, record, target, Purpose::Read).await?;
            if decision_of(&source) != Decision::Allow {
                return Ok(source);
            }
            first = first.or(Some(source));
        }
        Ok(first.unwrap_or(Err(Decision::Missing)))
    }

    // Quyết định duy nhất cho một người, kèm NGUỒN của quyền: `Err(Missing)` khi thiếu permission, `Ok(None)` khi ngoài phạm
    // vi, `Ok(Some(nguồn))` khi được. `check_on`, `require_on` và `access_on` cùng gọi hàm này, nên không thể lệch nhau.
    async fn source_alone<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        (kind, id): (&ShareKind, Uuid),
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<Result<Option<RecordAccess>, Decision>, Error> {
        let db = &crate::db::Via::of(db);
        let Some(reach) = self.reach(permission) else { return Ok(Err(Decision::Missing)) };
        self.fresh_for(permission)?;
        let relations = kind.relations_giving(permission);
        let tenant = self.tenant_id();
        let mut source = reach.covers(db, target, purpose).await?.then_some(RecordAccess::Scope);
        if source.is_none() && !relations.is_empty() {
            let mut shared =
                is_shared(db, tenant, kind, id, &relations, &self.share_subjects()).await?;
            if shared && let Some(fence) = self.fence() {
                shared = super::branch::within(db, tenant, target.org, &[fence]).await?;
            }
            source = shared.then_some(RecordAccess::Share);
        }
        // Key chỉ bản ghi đã chọn: tới được bản ghi chỉ vì nó được chia cho key, nên nguồn là chia sẻ.
        if source.is_some() && self.has_record_fence() {
            let key = self.api_key_id().map(ShareSubject::ApiKey);
            let shared = !relations.is_empty()
                && is_shared(db, tenant, kind, id, &relations, key.as_slice()).await?;
            source = shared.then_some(RecordAccess::Share);
        }
        Ok(Ok(source))
    }

    /// [`require_at`](Self::require_at) for a shareable record: `permission_denied` without the permission,
    /// `org_out_of_scope` when neither the scope nor a share reaches the record. For a read the service answers
    /// 404 instead (the record's existence is not revealed).
    #[autoxide_macros::unstable_pub]
    pub async fn require_on<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
        kind: &ShareKind,
        id: Uuid,
        target: OrgTarget,
    ) -> Result<(), Error> {
        self.require_on_for(db, permission.as_ref(), (kind, id), target, Purpose::Read).await
    }

    async fn require_on_for<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        record: (&ShareKind, Uuid),
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<(), Error> {
        for (position, who) in self.behind().into_iter().enumerate() {
            let asked = who.require_on_alone(db, permission, record, target, purpose).await;
            let Err(refused) = asked else { continue };
            if position > 0 {
                return Err(super::behind::of_approver(refused));
            }
            let Some(alone) = self.alone() else { return Err(refused) };
            let own = alone.require_on_alone(db, permission, record, target, purpose).await;
            return Err(who_lacks(refused, own));
        }
        Ok(())
    }

    // `require_on_for` cho riêng người này.
    async fn require_on_alone<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
        record: (&ShareKind, Uuid),
        target: OrgTarget,
        purpose: Purpose,
    ) -> Result<(), Error> {
        let source = self.source_alone(db, permission, record, target, purpose).await?;
        match decision_of(&source) {
            Decision::Allow => Ok(()),
            Decision::Missing => Err(self.refuse(permission)),
            Decision::OutOfScope => Err(org_out_of_scope(target.org, permission)),
        }
    }

    /// [`require_on`](Self::require_on) for WRITING the record: depth `own` reaches the caller's own records only
    /// inside the branch of its unit, as in [`require_write_at`](Self::require_write_at) (a share still opens the
    /// record by its relation), plus the record's unit and its ancestors must be active (otherwise `org_frozen`).
    /// Call it INSIDE the module's write transaction.
    #[autoxide_macros::unstable_pub]
    pub async fn require_write_on<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        transaction: &D,
        permission: &P,
        kind: &ShareKind,
        id: Uuid,
        target: OrgTarget,
    ) -> Result<(), Error> {
        let permission = permission.as_ref();
        let transaction = &crate::db::Via::of(transaction);
        self.require_on_for(transaction, permission, (kind, id), target, Purpose::Write).await?;
        OrgTree::ensure_writable(transaction, self.tenant_id(), target.org).await
    }

    /// [`scope`](Self::scope) for a shareable kind: the rows of `R` that `permission` reaches through the
    /// caller's scope OR a live share of the row (record ID column `id`), within the caller's unit fence; for an
    /// API key for selected records, only rows shared with the key. The same rule as
    /// [`check_on`](Self::check_on). `tenant` is the request's tenant: the subquery reads its shares only.
    #[autoxide_macros::unstable_pub]
    pub fn scope_on<R, T, U, P: AsRef<Permission> + ?Sized>(
        &self,
        tenant: &TenantContext,
        permission: &P,
        kind: &ShareKind,
        id: crate::db::Col<R, Uuid>,
        org: crate::db::Col<R, T>,
        owner: Option<crate::db::Col<R, U>>,
    ) -> Result<crate::db::Cond<R>, Error>
    where
        R: crate::db::Record,
        T: crate::db::DbValue,
        U: crate::db::DbValue,
    {
        let permission = permission.as_ref();
        // Câu con đọc chia sẻ của `tenant`, rào nút theo khách của người gọi: hai giá trị phải là một.
        debug_assert_eq!(
            tenant.id(),
            self.tenant_id(),
            "scope_on: the request's tenant is the caller's"
        );
        let mut condition = crate::db::Cond::all();
        for who in self.behind() {
            let rows = who.scope_alone(tenant, permission, kind, id, org, owner);
            // Có người thiếu hẳn permission: hỏi lại từng người để nói đúng ai thiếu.
            condition = condition.with(rows.map_err(|refused| {
                let asked = self.each_behind(|who| who.reach_or_refuse(permission).map(|_| ()));
                asked.err().unwrap_or(refused)
            })?);
        }
        Ok(condition)
    }

    // `scope_on` cho riêng người này.
    fn scope_alone<R, T, U>(
        &self,
        tenant: &TenantContext,
        permission: &Permission,
        kind: &ShareKind,
        id: crate::db::Col<R, Uuid>,
        org: crate::db::Col<R, T>,
        owner: Option<crate::db::Col<R, U>>,
    ) -> Result<crate::db::Cond<R>, Error>
    where
        R: crate::db::Record,
        T: crate::db::DbValue,
        U: crate::db::DbValue,
    {
        let reach = self.reach_or_refuse(permission)?;
        let relations = kind.relations_giving(permission);
        let now = Timestamp::now();
        let base = crate::db::Cond::from_condition(
            reach.condition_on(org.sq(), owner.map(crate::db::Col::sq)),
        );
        let mut condition = if reach.everywhere() || relations.is_empty() {
            base
        } else {
            let shared = shared_ids(kind, &relations, &self.share_subjects(), now);
            // Một trang của danh sách chạy hai nhánh (theo phạm vi; từ danh sách bản ghi được chia), mỗi nhánh theo
            // index của nó — OR buộc SQLite đọc và sắp mọi dòng thấy được. Cách đọc khác vẫn là `(phạm vi) OR id IN
            // (…)`. `object_id`: cột duy nhất `shared_ids` chọn.
            crate::db::Cond::all().with(id.or_in_kernel_sub(base, shared, "object_id", tenant))
        };
        if let Some(fence) = self.fence() {
            condition = condition.with(crate::db::Cond::from_condition(
                super::branch::condition_on(self.tenant_id(), &[fence], org.sq()),
            ));
        }
        if self.has_record_fence() {
            let key: Vec<ShareSubject> =
                self.api_key_id().map(ShareSubject::ApiKey).into_iter().collect();
            condition = if relations.is_empty() {
                // Loại không có quan hệ nào cho permission này: key chỉ-bản-ghi-đã-chọn không thấy gì.
                crate::db::Cond::any()
            } else {
                condition.with(id.in_kernel_sub(shared_ids(kind, &relations, &key, now), tenant))
            };
        }
        Ok(condition)
    }
}

fn decision_of(source: &Result<Option<RecordAccess>, Decision>) -> Decision {
    match source {
        Err(missing) => *missing,
        Ok(Some(_)) => Decision::Allow,
        Ok(None) => Decision::OutOfScope,
    }
}

/// Table of record shares (tenant level, in every data database).
pub(crate) const TABLE: &str = "kernel_shares";

// Điều kiện "chia sẻ còn hiệu lực cho một trong `subjects`, quan hệ trong `relations`, của loại `kind`" — một
// nguồn cho câu con của danh sách và câu kiểm một bản ghi. Bộ lọc khách do bên gọi thêm.
fn live_share(
    kind: &ShareKind,
    relations: &[&'static str],
    subjects: &[ShareSubject],
    now: Timestamp,
) -> Condition {
    let column = |name: &str| Expr::col((Alias::new(TABLE), Alias::new(name)));
    let mut anyone = Condition::any();
    for subject in subjects {
        anyone = anyone.add(
            Condition::all()
                .add(column("subject_kind").eq(subject.kind()))
                .add(column("subject_id").eq(subject.id())),
        );
    }
    Condition::all()
        .add(column("object_kind").eq(kind.name()))
        .add(column("relation").is_in(relations.iter().copied()))
        .add(column("ended_at").is_null())
        .add(Condition::any().add(column("expires_at").is_null()).add(column("expires_at").gt(now)))
        .add(anyone)
}

/// `SELECT object_id FROM kernel_shares WHERE <live share>`, without the tenant filter (added by `in_kernel_sub`).
pub(super) fn shared_ids(
    kind: &ShareKind,
    relations: &[&'static str],
    subjects: &[ShareSubject],
    now: Timestamp,
) -> SelectStatement {
    Query::select()
        .column((Alias::new(TABLE), Alias::new("object_id")))
        .from(Alias::new(TABLE))
        .cond_where(live_share(kind, relations, subjects, now))
        .to_owned()
}

/// Whether record `id` has a live share for one of `subjects` with one of `relations`.
async fn is_shared(
    db: &crate::db::Via<'_>,
    tenant: TenantId,
    kind: &ShareKind,
    id: Uuid,
    relations: &[&'static str],
    subjects: &[ShareSubject],
) -> Result<bool, Error> {
    if subjects.is_empty() {
        return Ok(false);
    }
    // `COUNT(*)` viết thẳng: `db` là `Via` của handle khách nên chốt chặn lúc chạy kiểm câu có lọc `tenant_id`.
    let statement = Query::select()
        .expr(Expr::cust("COUNT(*)"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col((Alias::new(TABLE), Alias::new("tenant_id"))).eq(tenant.as_uuid()))
        .and_where(Expr::col((Alias::new(TABLE), Alias::new("object_id"))).eq(id))
        .cond_where(live_share(kind, relations, subjects, Timestamp::now()))
        .to_owned();
    let count: i64 = match db.query_one(&statement).await? {
        Some(row) => row.try_get_by_index(0)?,
        None => 0,
    };
    Ok(count > 0)
}

/// The ids among `ids` that have a live share giving one of `relations` to one of `subjects`: one query.
async fn shared_object_ids(
    db: &crate::db::Via<'_>,
    tenant: TenantId,
    kind: &ShareKind,
    ids: &[Uuid],
    relations: &[&'static str],
    subjects: &[ShareSubject],
) -> Result<std::collections::HashSet<Uuid>, Error> {
    if subjects.is_empty() || ids.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    // Như `is_shared`, với `object_id IN (…)`, từng khúc 500 id: dưới trần tham số của SQLite và Postgres dù người gọi
    // đưa bao nhiêu bản ghi (một trang 200 dòng vẫn là một câu).
    let now = Timestamp::now();
    let mut found = std::collections::HashSet::new();
    for chunk in ids.chunks(500) {
        let statement = Query::select()
            .column((Alias::new(TABLE), Alias::new("object_id")))
            .from(Alias::new(TABLE))
            .and_where(Expr::col((Alias::new(TABLE), Alias::new("tenant_id"))).eq(tenant.as_uuid()))
            .and_where(
                Expr::col((Alias::new(TABLE), Alias::new("object_id")))
                    .is_in(chunk.iter().copied()),
            )
            .cond_where(live_share(kind, relations, subjects, now))
            .to_owned();
        for row in db.query_all(&statement).await? {
            found.insert(row.try_get_by_index::<Uuid>(0)?);
        }
    }
    Ok(found)
}

/// A row of the table `kernel_shares` (tenant level, in every data database).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_shares", scope = tenant)]
pub(crate) struct ShareRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: crate::db::TenantKey,
    pub object_kind: String,
    pub object_id: Uuid,
    pub subject_kind: String,
    pub subject_id: Uuid,
    pub relation: String,
    pub expires_at: Option<Timestamp>,
    pub granted_by: Uuid,
    pub created_at: Timestamp,
    /// End of the temporary access the granter shared through; `None`: shared with standing permissions.
    pub temporary_until: Option<Timestamp>,
    /// When the share was revoked or withdrawn; `None`: not ended. An ended row gives nothing; it stays until the sync
    /// retention period passes, so offline sync can tell the subject's devices to drop the record.
    pub ended_at: Option<Timestamp>,
}
