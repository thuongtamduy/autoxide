//! Record shares: the table `kernel_shares`, the registry of shareable kinds and the service that
//! grants and revokes shares. The access rule itself (what a share lets a caller reach) lives with the rest of the
//! access decision in [`crate::access`] (`check_on` / `scope_on`).
//!
//! - `kernel_shares` (tenant level, every data database): `object_kind` + `object_id` (the record), `subject_kind`
//!   (`user` / `role` / `org` / `api_key`) + `subject_id`, `relation`, `expires_at` (NULL: until revoked),
//!   `granted_by` (the nil UUID once ended or once the sharer's account is deleted), `created_at`,
//!   `temporary_until` (the end of the sharer's temporary access when they shared; NULL: standing permissions),
//!   `ended_at` (revoked, withdrawn or its record deleted; kept for offline sync until the retention period). Unique (`tenant_id`, `object_kind`, `object_id`, `subject_kind`, `subject_id`,
//!   `relation`); index (`tenant_id`, `subject_kind`, `subject_id`, `object_kind`, `object_id`) for the access
//!   subquery, and (`tenant_id`, `object_kind`, `object_id`, `id`) for the paged list of a record's shares.
//! - Granting never hands out access the granter lacks: they need the kind's manage permission on the record and
//!   every permission of the relation on it (through their scope or their own shares).
//! - Shares to an API key are made only when the key is created "for selected records only" (module `auth`,
//!   [`Shares::prepare_for_key`] + [`Shares::grant_to_key`]): a key's records are part of the key, chosen by its
//!   owner while signed in.
//! - Events `kernel.share_granted` / `kernel.share_revoked` (audit), in the same transaction as the change.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::access::share::ShareRow;
use crate::access::{Decision, Permission, Principal, ShareKind, ShareSubject};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::event::{Actor, EventInfo, Outbox};
use crate::pagination::{Page, PageRequest};
use crate::tenancy::{OrgTree, TenantContext};
use crate::time::Timestamp;

mod forget;
mod http;
mod keys;
mod registry;
mod temporary;

pub(crate) use http::{routes, tools};
#[cfg(feature = "unstable")]
pub use keys::KeyShares;
pub(crate) use registry::{Shareables, WeakShareables};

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

/// The events that tell who shared a record, and when.
pub(crate) const SHARE_EVENTS: [&str; 2] =
    [<Granted as crate::event::Event>::NAME, <Revoked as crate::event::Event>::NAME];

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
    /// Who shared it; the nil UUID once the sharer's account is deleted.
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

/// Grants and revokes record shares; modules get it with `context.require::<Shares>()`. Cheap to clone.
#[derive(Clone)]
pub struct Shares {
    kinds: Shareables,
    outbox: Outbox,
    recheck: crate::access::Recheck,
}

impl Shares {
    pub(crate) fn new(kinds: Shareables, outbox: Outbox, recheck: crate::access::Recheck) -> Self {
        Shares { kinds, outbox, recheck }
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

    /// Whether `principal` may list the shares of record `kind` / `id` now ([`page`](Self::page), the same rule): who shared
    /// it, and when, is told to nobody else.
    pub(crate) async fn may_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: &str,
    ) -> Result<bool, Error> {
        use crate::error::ErrorKind::{Forbidden, NotFound, Unauthenticated};
        // Loại không chia sẻ được (nữa), ID không phải UUID: không ai liệt kê được chia sẻ của nó.
        let (Some((kind, _, _)), Ok(id)) = (self.kinds.get(kind), id.parse()) else {
            return Ok(false);
        };
        match self.require_manage(tenant, principal, &kind, id).await {
            Ok(_) => Ok(true),
            // Phiên phải xác nhận lại (401) cũng là chưa xem được, như ở route danh sách chia sẻ.
            Err(error) if matches!(error.kind(), NotFound | Forbidden | Unauthenticated) => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    // Được trao `relation` trên bản ghi `id`: quản lý được chia sẻ của nó, qua rào của loại, và tự có mọi thứ quan hệ cho.
    async fn require_grant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &ShareKind,
        id: Uuid,
        relation: &crate::access::ShareRelation,
    ) -> Result<crate::access::OrgTarget, Error> {
        let target = self.require_manage(tenant, principal, kind, id).await?;
        require_guard(principal, kind, target)?;
        self.require_relation(tenant, principal, target, relation).await?;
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
        let object = input.object_id;
        let target = match self.require_grant(tenant, principal, &kind, object, relation).await {
            Ok(target) => target,
            Err(refused) => {
                let Some(alone) = principal.alone() else { return Err(refused) };
                let own = self.require_grant(tenant, alone, &kind, object, relation).await;
                return Err(crate::access::who_lacks(refused, own));
            }
        };
        // Chia sẻ permission nhạy cảm (`destructive` / `money` / `sensitive_data` / khách đánh dấu) là trao nó: vừa xác
        // nhận lại (step-up).
        if let Some(permission) =
            relation.permissions().iter().find(|p| principal.is_sensitive_to_give(p))
        {
            principal.require_fresh(permission)?;
        }
        // Quyền tạm (role đang kích hoạt) không kéo dài được bằng chia sẻ, cho chính mình hay cho NGƯỜI KHÁC: hạn chia sẻ
        // không vượt hạn kích hoạt, và chia sẻ mang dấu `temporary_until` để rút ngay khi quyền tạm kết thúc sớm
        // (`withdraw_temporary`). Không biết permission nào đến từ role tạm, nên mọi chia sẻ lúc đang giữ quyền tạm đều
        // bị cắt (an toàn: chia lại sau khi hết quyền tạm thì không bị cắt). Membership có điều kiện IP / giờ: không chia
        // cho chính mình, role mình giữ hay nút của mình.
        // Hạn ấy lấy trong transaction ghi bên dưới (`temporary_access_end`).
        if principal.is_own_subject(&subject)
            && matches!(principal.self_share(), crate::access::SelfShare::Refused)
        {
            return Err(Error::forbidden(
                "kernel.share_self_temporary",
                "Part of your permissions holds only from some addresses or at some hours; you cannot \
                 share a record with yourself, a role you hold or a unit of yours. Ask someone else \
                 to share it.",
            ));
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
        let temporary_until = self.temporary_access_end(&transaction, tenant, principal).await?;
        let expires_at = sooner(input.expires_at, temporary_until);
        let Upserted { share, created, changed: wrote } = upsert(
            &transaction,
            tenant,
            &kind,
            input.object_id,
            subject,
            relation.name(),
            Granting { expires_at, by: principal.user_id(), temporary_until },
        )
        .await?;
        // Không đổi gì (chia sẻ lâu dài còn hiệu lực giữ nguyên): không event, không dòng thay đổi.
        if !wrote {
            transaction.rollback().await?;
            return Ok((share, false));
        }
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("{}:{}", kind.name(), input.object_id)),
                &Granted(changed(&share)),
            )
            .await?;
        // Loại cũng đồng bộ ngoại tuyến: một dòng thay đổi để thiết bị của người vừa được chia nhận bản ghi ngay (luồng
        // thay đổi theo bản ghi, không theo chia sẻ). Thiết bị khác đã có bản ghi nhận lại bản hiện tại — vô hại.
        if let Some((log, resource)) = self.kinds.synced(kind.name()) {
            log.changed(&transaction, tenant, &resource, input.object_id, target).await?;
        }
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
            .filter(ShareRow::ENDED_AT.is_null())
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
        // Kết thúc, không xoá: sync ngoại tuyến cần dòng để báo thiết bị của người từng được chia bỏ bản ghi
        // (`SyncLog::changes`); worker dọn dòng sau hạn giữ của sync.
        let deleted = transaction
            .update::<ShareRow>()
            .set(ShareRow::ENDED_AT, Some(Timestamp::now()))
            .set(ShareRow::GRANTED_BY, Uuid::nil())
            .filter(ShareRow::ID.eq(id))
            .filter(ShareRow::ENDED_AT.is_null())
            .exec()
            .await?;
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
            .filter(ShareRow::ENDED_AT.is_null())
            .page(ShareRow::ID, page)
            .await?;
        Ok(rows.map(Share::from))
    }
}

/// Two shares of the same record with the same subject at the same moment.
fn share_busy() -> Error {
    Error::conflict(
        "kernel.share_busy",
        "This record was being shared with the same subject at the same moment. Send the request again.",
    )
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

/// Expiry, sharer and the temporary access the sharer holds, for one share.
#[derive(Debug, Clone, Copy)]
struct Granting {
    expires_at: Option<Timestamp>,
    by: Uuid,
    /// End of the temporary access the sharer holds; `None`: shared with standing access.
    temporary_until: Option<Timestamp>,
}

/// What `upsert` did: the share as it stands, whether it is new to the subject (a new row, or one that had ended or
/// expired), and whether anything was written.
struct Upserted {
    share: Share,
    created: bool,
    changed: bool,
}

// Một dòng cho (bản ghi, chủ thể, quan hệ): chia lại thì chỉ đổi hạn, người chia và dấu quyền tạm. Đọc (khoá dòng) rồi
// ghi trong CÙNG transaction ghi (SQLite: một bên ghi; Postgres: hai lệnh cùng lúc tạo dòng mới thì bên sau gặp khoá duy
// nhất và nhận 409, gửi lại là xong).
async fn upsert(
    transaction: &crate::db::TenantTx,
    tenant: &TenantContext,
    kind: &ShareKind,
    object: Uuid,
    subject: ShareSubject,
    relation: &str,
    granting: Granting,
) -> Result<Upserted, Error> {
    let Granting { expires_at, by: granted_by, temporary_until } = granting;
    let existing = transaction
        .find::<ShareRow>()
        .filter(ShareRow::OBJECT_KIND.eq(kind.name().to_owned()))
        .filter(ShareRow::OBJECT_ID.eq(object))
        .filter(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
        .filter(ShareRow::SUBJECT_ID.eq(subject.id()))
        .filter(ShareRow::RELATION.eq(relation.to_owned()))
        // Khoá dòng: thu hồi cùng lúc (Postgres) chờ hay được chờ, không lọt giữa lúc đọc và lúc ghi — không thì lượt chia
        // này đọc dòng còn sống, thu hồi kết thúc nó, rồi lượt chia ghi `ended_at = NULL`: chia sẻ vừa thu hồi sống lại
        // mà báo là "không mới". Sau khoá, Postgres trả bản mới nhất của dòng.
        .for_update()
        .one()
        .await?;
    if let Some(mut row) = existing {
        // Chia sẻ lâu dài (người chia không dùng quyền tạm) đã có: lượt chia bằng quyền tạm không đè, không thì quyền tạm
        // kết thúc sớm (`withdraw_temporary`) hay hết hạn sẽ lấy mất chia sẻ người khác đã cho.
        // Đã kết thúc (thu hồi, chờ dọn) hay đã hết hạn: không còn cho quyền gì — chia lại là chia sẻ mới.
        let ended =
            row.ended_at.is_some() || row.expires_at.is_some_and(|at| at <= Timestamp::now());
        if !ended && row.temporary_until.is_none() && temporary_until.is_some() {
            return Ok(Upserted { share: Share::from(row), created: false, changed: false });
        }
        // Dòng đã kết thúc / hết hạn thì dùng lại như chia sẻ mới: id và lúc tạo mới.
        let (id, created_at) =
            if ended { (Uuid::now_v7(), Timestamp::now()) } else { (row.id, row.created_at) };
        let touched = transaction
            .update::<ShareRow>()
            .set(ShareRow::ID, id)
            .set(ShareRow::CREATED_AT, created_at)
            .set(ShareRow::EXPIRES_AT, expires_at)
            .set(ShareRow::GRANTED_BY, granted_by)
            .set(ShareRow::TEMPORARY_UNTIL, temporary_until)
            .set(ShareRow::ENDED_AT, None::<Timestamp>)
            .filter(ShareRow::ID.eq(row.id))
            .exec()
            .await?;
        // Dòng vừa bị worker dọn (Postgres, giữa lúc đọc và lúc ghi): như hai lượt chia cùng lúc.
        if touched == 0 {
            return Err(share_busy());
        }
        row.id = id;
        row.created_at = created_at;
        row.expires_at = expires_at;
        row.granted_by = granted_by;
        row.temporary_until = temporary_until;
        row.ended_at = None;
        return Ok(Upserted { share: Share::from(row), created: ended, changed: true });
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
        temporary_until,
        ended_at: None,
    };
    // Hai lượt chia cùng lúc (Postgres; SQLite ghi tuần tự): lượt sau chạm unique index — trả `kernel.share_busy`
    // (409, gửi lại là xong) thay vì lỗi nội bộ.
    match transaction.insert(row.clone()).exec().await {
        Ok(_) => Ok(Upserted { share: Share::from(row), created: true, changed: true }),
        Err(error) if crate::db::is_unique_violation(&error) => {
            Err(share_busy().with_source(error))
        }
        Err(error) => Err(error),
    }
}

/// The sooner of two ends, where `None` is no end.
fn sooner(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Ord::min(a, b)),
        (a, b) => a.or(b),
    }
}
