//! Service của ghi chú: MỌI logic nằm ở đây. Handler REST và tool MCP chỉ lấy dữ liệu
//! vào, kiểm permission, gọi service — nên hai đường cho cùng một kết quả.
//!
//! Mỗi lệnh ghi đi cùng một event trong CÙNG transaction (luật kiến trúc 3): thay đổi
//! và dòng audit log hoặc cùng có, hoặc cùng không.
//!
//! Ghi chú thuộc một khách: mọi hàm nhận `&TenantContext` và truy vấn qua `tenant.db()` — handle
//! của lớp `db` tự lọc MỌI truy vấn theo khách, `INSERT` dòng của khách khác bị từ chối.
//! Module không gọi thư viện database nào trực tiếp.
//!
//! Ghi chú thuộc một nút của cây tổ chức — đây là ví dụ mẫu của "dữ liệu theo nút":
//! danh sách lọc bằng `principal.scope(…)` (nút + người sở hữu); một ghi chú đọc bằng
//! `require_at`, ghi bằng `require_write_at` TRONG transaction ghi (nút đang khoá thì từ chối).
//! Ghi chú ngoài phạm vi báo như không có (404).

use autoxide_kernel::access::{OrgTarget, Principal, Scope};
use autoxide_kernel::db::trash::{Purge, Trash};
use autoxide_kernel::db::{Queries as _, TenantKey, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::{ShareTarget, Shares};
use autoxide_kernel::unstable::flags::{FeatureFlags, Flag};
use autoxide_kernel::unstable::sync::{ChangesQuery, SyncChange, SyncLog, SyncResource};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{NoteSummary, Notes};
use crate::events::{self, Change};
use crate::permissions::{NOTE_SHARES, NOTES_READ, NOTES_WRITE};

pub(crate) use crate::entity::Note;

/// Dữ liệu để tạo ghi chú (đã qua kiểm độ dài ở REST / MCP).
#[derive(Debug, Clone)]
pub(crate) struct NewNote {
    pub title: String,
    pub body: String,
    /// Nút của ghi chú; `None`: nút duy nhất người tạo được ghi (gốc khi có quyền toàn khách).
    pub org_id: Option<Uuid>,
}

/// Ghi chú đã kiểm, sẵn để ghi: tên đã chuẩn hoá, nút và người sở hữu đã chọn.
#[derive(Debug, Clone)]
pub(crate) struct PreparedNote {
    pub id: Uuid,
    pub title: String,
    pub body: String,
    pub org: OrgId,
    pub owner: Uuid,
}

/// Kiểm `input` của `principal` (độ dài, nút mặc định) — không đọc database.
fn prepare(
    tenant: &TenantContext,
    principal: &Principal,
    input: NewNote,
    id: Uuid,
) -> Result<PreparedNote, Error> {
    let owner = owner(Actor::from(principal))?;
    let title = check(Some(&input.title), Some(&input.body))?.unwrap_or_default();
    let org = match input.org_id {
        Some(org) => OrgId::from_uuid(org),
        None => default_org(tenant, principal)?,
    };
    Ok(PreparedNote { id, title, body: input.body, org, owner })
}

/// Thay đổi cho một ghi chú; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct NoteChanges {
    pub title: Option<String>,
    pub body: Option<String>,
}

// Service không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi.
pub(crate) struct NoteService {
    outbox: Outbox,
    /// Quyền dùng theo gói: hạn mức số ghi chú.
    entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Luồng thay đổi cho app ngoại tuyến: mỗi lệnh ghi thêm một dòng trong CÙNG
    /// transaction, như event.
    sync: SyncLog,
    /// Thùng rác của kernel: hạn giữ (`AUTOXIDE_TRASH_RETENTION_DAYS`) và job dọn.
    trash: Trash,
    /// Feature flag của kernel: hỏi flag `notes.stats` đã bật cho người gọi chưa.
    flags: FeatureFlags,
}

/// Feature flag mẫu: endpoint thử nghiệm `GET /api/v1/notes/{id}/stats` chỉ trả lời khi flag bật cho người gọi
/// (khách tự bật, hay nhân sự nền tảng mở dần theo phần trăm người dùng). Khác hạn mức `NOTES_LIMIT` (gói bán):
/// flag là thử nghiệm tạm thời, xong thì gỡ flag và giữ (hay bỏ) tính năng.
pub(crate) const NOTE_STATS: Flag = Flag::new(
    "notes.stats",
    "Experimental: word and character counts of a note at `GET /api/v1/notes/{id}/stats`.",
);

/// Số đếm của một ghi chú (endpoint thử nghiệm sau flag `notes.stats`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoteStats {
    pub words: u64,
    pub characters: u64,
}

/// Ghi chú đồng bộ được với app ngoại tuyến: danh sách ở `/api/v1/notes`.
pub(crate) const NOTES_SYNC: SyncResource =
    SyncResource::new("notes", "", NOTES_READ, "Your notes, in your scope of `notes.read`.");

/// Hạn mức số ghi chú của một khách. Mẫu cho module khác: khai trong `Manifest::limits`,
/// giữ chỗ trước transaction, xác nhận khi xong, trả lại khi lỗi hay khi xoá.
pub(crate) const NOTES_LIMIT: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::count("notes.notes", "Notes a tenant can keep.");

fn note_reference(id: Uuid) -> String {
    format!("notes.note:{id}")
}

impl NoteService {
    pub(crate) fn new(
        outbox: Outbox,
        entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
        sync: SyncLog,
        trash: Trash,
    ) -> Self {
        NoteService { outbox, entitlements, sync, trash, flags: FeatureFlags::default() }
    }

    /// Gắn feature flag của kernel (từ `context.kernel()` trong `start`). Service dựng tay trong test không gắn thì
    /// endpoint thử nghiệm báo lỗi nội bộ, phần còn lại chạy như thường.
    pub(crate) fn with_flags(mut self, flags: FeatureFlags) -> Self {
        self.flags = flags;
        self
    }

    /// Số từ và ký tự của ghi chú `id`. Flag `notes.stats` tắt cho người gọi thì 404 `feature_flag_off`, như thể
    /// endpoint chưa có; ghi chú ngoài phạm vi `notes.read` báo như không có.
    pub(crate) async fn stats(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<NoteStats, Error> {
        // Hỏi flag TRƯỚC khi đọc ghi chú: flag tắt thì không lộ ghi chú có hay không. Đọc từ cache của kernel, không
        // tốn query ở đường nóng.
        self.flags.require(&NOTE_STATS, principal).await?;
        let note = self.get(tenant, principal, id).await?;
        let text = format!("{} {}", note.title, note.body);
        let words = u64::try_from(text.split_whitespace().count()).unwrap_or(u64::MAX);
        let characters = u64::try_from(note.title.chars().count() + note.body.chars().count())
            .unwrap_or(u64::MAX);
        Ok(NoteStats { words, characters })
    }

    /// Thùng rác (hạn giữ, cho danh sách thùng rác).
    pub(crate) fn trash(&self) -> &Trash {
        &self.trash
    }

    /// Tạo ghi chú của `actor` trong khách `tenant`. Tên trùng với ghi chú khác của cùng người
    /// thì `notes.title_taken`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewNote,
    ) -> Result<Note, Error> {
        // Giữ chỗ hạn mức TRƯỚC transaction ghi của module (SQLite chỉ một bên ghi), xác nhận khi
        // ghi xong, trả lại khi lỗi.
        let id = Uuid::now_v7();
        let reference = note_reference(id);
        self.entitlements.reserve(tenant.id(), &NOTES_LIMIT, 1, &reference).await?;
        let created = self.insert(tenant, principal, input, id).await;
        match &created {
            Ok(_) => self.entitlements.confirm(tenant.id(), &NOTES_LIMIT, &reference).await?,
            Err(_) => self.entitlements.release(tenant.id(), &NOTES_LIMIT, &reference).await?,
        }
        created
    }

    async fn insert(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewNote,
        id: Uuid,
    ) -> Result<Note, Error> {
        let prepared = prepare(tenant, principal, input, id)?;
        let transaction = tenant.db().begin_write().await?;
        let note = self.insert_in(&transaction, tenant, principal, prepared).await?;
        transaction.commit().await?;
        tracing::info!(note_id = %note.id, "note created");
        Ok(note)
    }

    /// Ghi ghi chú đã kiểm `note` trong `transaction` (không commit): kiểm quyền ghi ở nút (nút đang khoá →
    /// `org_frozen`), thêm dòng, event, luồng thay đổi. Tạo qua REST / MCP và nhập hàng loạt dùng chung hàm này.
    pub(crate) async fn insert_in(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        note: PreparedNote,
    ) -> Result<Note, Error> {
        let PreparedNote { id, title, body, org, owner } = note;
        // Nút do người gọi nêu: ngoài phạm vi → 403 `org_out_of_scope`; nút đang khoá → `org_frozen`.
        principal.require_write_at(transaction, &NOTES_WRITE, at(org, owner)).await?;
        let now = now();
        let note = Note {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: Some(org.as_uuid()),
            owner_id: owner,
            title: title.clone(),
            body,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            deleted_by: None,
        };
        transaction
            .insert(note.clone())
            .exec()
            .await
            .map_err(|error| title_conflict(error, &title))?;
        let event = events::NoteCreated(Change { before: None, after: Some(snapshot(&note)) });
        self.outbox
            .record(transaction, tenant, Actor::from(principal), events::note_subject(note.id), &event)
            .await?;
        self.sync.changed(transaction, tenant, &NOTES_SYNC, note.id, target(tenant, &note)).await?;
        Ok(note)
    }

    /// Kiểm một ghi chú sẽ nhập (không ghi): độ dài, nút, quyền ghi ở nút (chưa khoá nút), tên chưa trùng với ghi
    /// chú đã có của người nhập. Trùng trong cùng file thì lúc ghi mới thấy (`notes.title_taken`).
    pub(crate) async fn check_import(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewNote,
    ) -> Result<PreparedNote, Error> {
        let prepared = prepare(tenant, principal, input, Uuid::now_v7())?;
        // Kiểm sớm, không khoá: lúc ghi `insert_in` kiểm lại quyền trong transaction và index unique chặn tên trùng.
        let read = tenant.db().read();
        principal
            .require_write_at_unlocked(&read, &NOTES_WRITE, at(prepared.org, prepared.owner))
            .await?;
        let taken = read
            .find::<Note>()
            .filter(Note::OWNER_ID.eq(prepared.owner))
            .filter(Note::TITLE.eq(prepared.title.clone()))
            .exists()
            .await?;
        if taken {
            return Err(Error::conflict(
                "notes.title_taken",
                "You already have a note titled `{title}`. Choose another title.",
            )
            .with_param("title", prepared.title.clone()));
        }
        Ok(prepared)
    }

    /// Quyền dùng theo gói (giữ chỗ hạn mức cho một lô nhập).
    pub(crate) fn entitlements(&self) -> &autoxide_kernel::unstable::entitlement::EntitlementsHandle {
        &self.entitlements
    }

    /// Một trang ghi chú trong phạm vi `notes.read` của người gọi, mới tạo trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Note>, Error> {
        // Phạm vi `notes.read` CỘNG ghi chú được chia sẻ cho người gọi: một câu con có index.
        let scope = principal.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        tenant.db().read().find::<Note>().filter(scope).page(Note::ID, page).await
    }

    /// Ghi chú đã đổi (hay bị xoá) sau con trỏ của `query`, trong phạm vi `notes.read` của người
    /// gọi. Ghi chú nay ngoài phạm vi thành dấu xoá.
    pub(crate) async fn changes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &ChangesQuery,
    ) -> Result<Page<SyncChange<Note>>, Error> {
        let scope = principal.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        self.sync
            .changes(tenant, principal, &NOTES_SYNC, query, |ids| async move {
                let notes = tenant
                    .db()
                    .read()
                    .find::<Note>()
                    .filter(Note::ID.is_in(ids))
                    .filter(scope)
                    .all()
                    .await?;
                Ok(notes.into_iter().map(|note| (note.id, note.updated_at, note)).collect())
            })
            .await
    }

    /// Ghi chú `id`. Ngoài phạm vi `notes.read` (hay của khách khác) báo như không có.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Note, Error> {
        let read = tenant.db().read();
        let note = read
            .find::<Note>()
            .filter(Note::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let target = target(tenant, &note);
        hidden(principal.require_on(&read, &NOTES_READ, &NOTE_SHARES, id, target).await, id)?;
        Ok(note)
    }

    /// Đổi tên hay nội dung ghi chú `id` của `actor`.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: NoteChanges,
        expected: Option<Timestamp>,
    ) -> Result<Note, Error> {
        let actor = Actor::from(principal);
        let title = check(changes.title.as_deref(), changes.body.as_deref())?;
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Note>()
            .filter(Note::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        writable(principal, &transaction, tenant, &before).await?;
        let mut update =
            transaction.update::<Note>().set(Note::UPDATED_AT, now()).filter(Note::ID.eq(id));
        if let Some(title) = &title {
            update = update.set(Note::TITLE, title.clone());
        }
        if let Some(body) = changes.body {
            update = update.set(Note::BODY, body);
        }
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
            update = update.filter(Note::UPDATED_AT.eq(expected));
        }
        let changed = update
            .returning()
            .await
            .map_err(|error| title_conflict(error, title.as_deref().unwrap_or_default()))?;
        let Some(after) = changed.into_iter().next() else {
            // Người khác vừa sửa: 412 kèm bản hiện tại, để app ngoại tuyến tự gộp.
            return Err(autoxide_kernel::version::changed_with(
                &crate::http::NoteResponse::from(before.clone()),
                before.updated_at,
            ));
        };
        let change = Change { before: Some(snapshot(&before)), after: Some(snapshot(&after)) };
        let event = events::NoteUpdated(change);
        self.outbox.record(&transaction, tenant, actor, events::note_subject(id), &event).await?;
        self.sync.changed(&transaction, tenant, &NOTES_SYNC, id, target(tenant, &after)).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Đưa ghi chú `id` vào thùng rác (xoá mềm): biến mất khỏi mọi danh sách, khôi phục được tới khi job dọn xoá
    /// vĩnh viễn. Hai request xoá cùng lúc: một bên nhận `notes.note_not_found`. Ghi chú trong thùng rác VẪN tính
    /// vào hạn mức tới khi xoá vĩnh viễn (như file): khôi phục không bao giờ vượt hạn mức, và không phải giữ chỗ lại —
    /// hai lần khôi phục cùng lúc không làm lệch sổ. Chia sẻ của nó giữ nguyên để khôi phục thì còn.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let note = transaction
            .find::<Note>()
            .filter(Note::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        writable(principal, &transaction, tenant, &note).await?;
        // `trash` chỉ khớp ghi chú còn sống: request khác vừa xoá trước thì 0 dòng.
        let trashed =
            transaction.trash::<Note>(actor.user_id).filter(Note::ID.eq(id)).exec().await?;
        if trashed == 0 {
            transaction.rollback().await?;
            return Err(not_found(id));
        }
        let event = events::NoteDeleted(Change { before: Some(snapshot(&note)), after: None });
        self.outbox.record(&transaction, tenant, actor, events::note_subject(id), &event).await?;
        // App ngoại tuyến thấy ghi chú trong thùng rác như đã xoá; khôi phục thì nhận lại như ghi chú đổi.
        self.sync.deleted(&transaction, tenant, &NOTES_SYNC, id, target(tenant, &note)).await?;
        transaction.commit().await
    }

    /// Một trang thùng rác trong phạm vi `notes.read` của người gọi, mới xoá trước theo ID (mặc định).
    pub(crate) async fn list_trash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Note>, Error> {
        let scope = principal.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        tenant.db().read().find::<Note>().only_deleted().filter(scope).page(Note::ID, page).await
    }

    /// Khôi phục ghi chú `id` từ thùng rác. Cần `notes.write` phủ ghi chú như sửa; tên đã bị ghi chú sống khác lấy
    /// thì `notes.title_taken`. Không đụng hạn mức: ghi chú trong thùng rác vẫn đang được tính.
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Note, Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let note = transaction
            .find::<Note>()
            .only_deleted()
            .filter(Note::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        writable(principal, &transaction, tenant, &note).await?;
        let restored = transaction
            .restore::<Note>()
            .filter(Note::ID.eq(id))
            .returning()
            .await
            .map_err(|error| title_conflict(error, &note.title))?;
        let Some(after) = restored.into_iter().next() else {
            transaction.rollback().await?;
            return Err(not_found(id));
        };
        let event = events::NoteRestored(Change { before: None, after: Some(snapshot(&after)) });
        self.outbox.record(&transaction, tenant, actor, events::note_subject(id), &event).await?;
        self.sync.changed(&transaction, tenant, &NOTES_SYNC, id, target(tenant, &after)).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá vĩnh viễn ghi chú `id` đang ở thùng rác. Cần `notes.write` phủ ghi chú; ghi chú còn sống thì
    /// `notes.note_not_found` (đưa vào thùng rác trước).
    pub(crate) async fn purge(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let note = transaction
            .find::<Note>()
            .only_deleted()
            .filter(Note::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        writable(principal, &transaction, tenant, &note).await?;
        let purged = transaction.purge::<Note>().filter(Note::ID.eq(id)).exec().await?;
        if purged == 0 {
            transaction.rollback().await?;
            return Err(not_found(id));
        }
        self.forget_purged(&transaction, tenant, actor, &note).await?;
        transaction.commit().await?;
        // Xoá vĩnh viễn mới trả chỗ trong hạn mức.
        self.entitlements.release(tenant.id(), &NOTES_LIMIT, &note_reference(id)).await
    }

    // Phần đi cùng một ghi chú bị xoá vĩnh viễn, trong transaction của lệnh xoá: chia sẻ của nó, event.
    async fn forget_purged(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        note: &Note,
    ) -> Result<(), Error> {
        Shares::forget_object(transaction, tenant, &NOTE_SHARES, note.id).await?;
        let event = events::NotePurged(Change { before: Some(snapshot(note)), after: None });
        self.outbox.record(transaction, tenant, actor, events::note_subject(note.id), &event).await
    }
}

/// Job dọn thùng rác của kernel (`notes.purge_trash`) gọi vào đây, ở khách của từng ghi chú: xoá vĩnh viễn như
/// `DELETE /trash/{id}`, người làm là hệ thống. Nhận lại cùng ID cũng không sao: ghi chú đã xoá không còn khớp.
#[autoxide_kernel::async_trait]
impl Purge for NoteService {
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Kiểm lại trong transaction ghi: ghi chú có thể vừa được khôi phục, hay xoá lại (mốc mới). `for_update`: khoá
        // dòng ngay lúc đọc — trên Postgres (READ COMMITTED) một lệnh khôi phục commit xen giữa câu đọc và câu xoá
        // thì dòng đó bị loại khỏi kết quả đọc, nên không ghi event / xoá chia sẻ / trả hạn mức của ghi chú đang sống.
        let due = Note::DELETED_AT.lt(Some(trashed_before));
        let ids = Note::ID.is_in(ids.iter().copied());
        let notes = transaction
            .find::<Note>()
            .only_deleted()
            .filter(ids.clone())
            .filter(due.clone())
            .for_update()
            .all()
            .await?;
        transaction.purge::<Note>().filter(ids).filter(due).exec().await?;
        for note in &notes {
            self.forget_purged(&transaction, tenant, Actor::system(), note).await?;
        }
        transaction.commit().await?;
        for note in &notes {
            self.entitlements.release(tenant.id(), &NOTES_LIMIT, &note_reference(note.id)).await?;
        }
        tracing::info!(notes = notes.len(), "trashed notes purged");
        Ok(())
    }
}

/// Mọi ghi chú của người dùng, cho bản xuất dữ liệu cá nhân.
#[autoxide_kernel::async_trait]
impl PersonalData for NoteService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_notes(tenant, user_id).await
    }
}

/// Tài khoản bị xoá thì xoá mọi ghi chú của người đó.
#[autoxide_kernel::async_trait]
impl EventHandler for NoteService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let removed = forget_user(&self.sync, event).await?;
        // Trả lại hạn mức như xoá từng ghi chú (không chờ job đối soát `NoteCounter`).
        for id in removed {
            self.entitlements.release(event.tenant.id(), &NOTES_LIMIT, &note_reference(id)).await?;
        }
        Ok(())
    }
}

/// Phần dữ liệu cá nhân của module khi nó đang tắt (chế độ "nghỉ"): cùng bản xuất và cùng
/// việc xoá như khi bật, chỉ cần luồng thay đổi — không cần cả service.
pub(crate) struct DormantNotes {
    pub sync: SyncLog,
}

#[autoxide_kernel::async_trait]
impl PersonalData for DormantNotes {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_notes(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantNotes {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Module tắt: không có sổ hạn mức; job đối soát đếm lại khi bật.
        forget_user(&self.sync, event).await.map(|_| ())
    }
}

/// Mọi ghi chú của người dùng, KỂ CẢ ghi chú trong thùng rác (vẫn là dữ liệu đang lưu về họ; `deleted_at` cho biết).
async fn export_notes(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let notes = tenant
        .db()
        .read()
        .find::<Note>()
        .with_deleted()
        .filter(Note::OWNER_ID.eq(user_id))
        .order_asc(Note::ID)
        .all()
        .await?;
    let notes: Vec<Value> = notes
        .iter()
        .map(|note| {
            json!({
                "id": note.id,
                "title": note.title,
                "body": note.body,
                "created_at": note.created_at,
                "updated_at": note.updated_at,
                "deleted_at": note.deleted_at,
            })
        })
        .collect();
    Ok(Value::Array(notes))
}

/// Xoá vĩnh viễn mọi ghi chú của người bị xoá tài khoản, kể cả ghi chú trong thùng rác — trong khách của event (cùng
/// người ở khách khác là tài khoản khác). Nhận lại event cũng không sao: lần sau không còn gì để xoá. Trả ID các ghi
/// chú đã xoá (để trả hạn mức: ghi chú trong thùng rác cũng đang được tính).
async fn forget_user(sync: &SyncLog, event: &Delivered) -> Result<Vec<Uuid>, Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(Vec::new());
    };
    let tenant = &event.tenant;
    let transaction = tenant.db().begin_write().await?;
    let notes =
        transaction.find::<Note>().with_deleted().filter(Note::OWNER_ID.eq(user_id)).all().await?;
    // `delete` xoá mọi dòng khớp, cả dòng trong thùng rác.
    let deleted = transaction.delete::<Note>().filter(Note::OWNER_ID.eq(user_id)).exec().await?;
    for note in &notes {
        // App ngoại tuyến của người khác (vd quản lý thấy ghi chú cả nút) nhận dấu xoá; ghi chú trong thùng rác đã
        // có dấu xoá lúc vào thùng rác.
        if note.deleted_at.is_none() {
            sync.deleted(&transaction, tenant, &NOTES_SYNC, note.id, target(tenant, note)).await?;
        }
        // Chia sẻ của ghi chú đi cùng ghi chú, như xoá vĩnh viễn.
        Shares::forget_object(&transaction, tenant, &NOTE_SHARES, note.id).await?;
    }
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, notes = deleted, "notes of a deleted user removed");
    Ok(notes.into_iter().map(|note| note.id).collect())
}

/// Nút và người sở hữu của một ghi chú, để kernel kiểm người chia sẻ có quyền trên nó.
#[autoxide_kernel::async_trait]
impl ShareTarget for NoteService {
    async fn target(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        // `read_latest()`: chia sẻ thường làm ngay sau khi tạo ghi chú; bản sao đọc (`DATABASE_READ_URL`) có thể chưa
        // thấy nó và trả 404 như không có.
        let note = tenant.db().read_latest().find::<Note>().filter(Note::ID.eq(id)).one().await?;
        Ok(note.map(|note| target(tenant, &note)))
    }
}

#[autoxide_kernel::async_trait]
impl Notes for NoteService {
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<NoteSummary>, Error> {
        let note = tenant.db().read().find::<Note>().filter(Note::ID.eq(id)).one().await?;
        Ok(note.map(|note| NoteSummary { id: note.id, owner_id: note.owner_id, title: note.title }))
    }
}

/// Đích kiểm quyền của ghi chú: nút và người sở hữu.
fn target(tenant: &TenantContext, note: &Note) -> OrgTarget {
    let org = note.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
    OrgTarget::new(org, Some(note.owner_id))
}

fn at(org: OrgId, owner: Uuid) -> OrgTarget {
    OrgTarget::new(org, Some(owner))
}

/// Sửa / xoá ghi chú: cần `notes.write` phủ ghi chú (không phủ mà đọc được thì 403, đọc cũng
/// không được thì 404 — không lộ ghi chú tồn tại); nút đang khoá → `org_frozen`.
async fn writable(
    principal: &Principal,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    note: &Note,
) -> Result<(), Error> {
    let target = target(tenant, note);
    let id = note.id;
    if principal.require_on(transaction, &NOTES_READ, &NOTE_SHARES, id, target).await.is_err()
        && principal.require_on(transaction, &NOTES_WRITE, &NOTE_SHARES, id, target).await.is_err()
    {
        return Err(not_found(id));
    }
    principal.require_write_on(transaction, &NOTES_WRITE, &NOTE_SHARES, id, target).await
}

/// Ghi chú ngoài phạm vi đọc báo như không có.
fn hidden(result: Result<(), Error>, id: Uuid) -> Result<(), Error> {
    result.map_err(|error| if error.code() == "org_out_of_scope" { not_found(id) } else { error })
}

/// Nút của ghi chú mới khi người tạo không nêu: gốc nếu họ có `notes.write` cho cả khách; nút
/// duy nhất nếu mọi grant ở một nút; nhiều nút thì phải chọn (`notes.org_required`).
fn default_org(tenant: &TenantContext, principal: &Principal) -> Result<OrgId, Error> {
    let grants = principal.grants(&NOTES_WRITE);
    if grants.is_empty() || grants.iter().any(|grant| grant.scope == Scope::Tenant) {
        return Ok(root_of(tenant.id()));
    }
    let first = grants[0].org;
    if grants.iter().all(|grant| grant.org == first) {
        return Ok(first);
    }
    Err(Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "notes.org_required",
        "You work in several organization units: give `org_id` for the note.",
    )
    .with_field(FieldError::new(
        "org_id",
        "required",
        "you work in several organization units: choose the unit of the note",
    )))
}

/// Người dùng của `actor`. Ghi chú luôn thuộc một người; "hệ thống" không có ghi chú.
fn owner(actor: Actor) -> Result<Uuid, Error> {
    actor.user_id.ok_or_else(|| Error::internal("notes need a signed-in user"))
}

/// Độ dài tối đa của tên và nội dung, theo ký tự.
const TITLE_MAX_LENGTH: usize = 200;
const BODY_MAX_LENGTH: usize = 10_000;

/// Kiểm tên (bỏ khoảng trắng hai đầu, 1 tới 200 ký tự) và nội dung (tối đa 10000 ký
/// tự) — trường `None` bỏ qua. Mọi lỗi báo một lần. Trả tên đã chuẩn hoá.
fn check(title: Option<&str>, body: Option<&str>) -> Result<Option<String>, Error> {
    let title = title.map(str::trim);
    let mut problems = Vec::new();
    if title.is_some_and(|title| !(1..=TITLE_MAX_LENGTH).contains(&title.chars().count())) {
        problems.push(
            FieldError::new(
                "title",
                "length",
                "must be 1 to {title_max_length} characters, not only spaces",
            )
            .with_param("title_max_length", TITLE_MAX_LENGTH),
        );
    }
    if body.is_some_and(|body| body.chars().count() > BODY_MAX_LENGTH) {
        problems.push(
            FieldError::new("body", "length", "must be at most {body_max_length} characters long")
                .with_param("body_max_length", BODY_MAX_LENGTH),
        );
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(title.map(str::to_owned))
}

/// Vi phạm index unique (chủ, tên) thành lỗi 409 dễ hiểu; lỗi khác giữ nguyên.
fn title_conflict(error: Error, title: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "notes.title_taken",
            "You already have a note titled `{title}`. Choose another title.",
        )
        .with_param("title", title)
    } else {
        error
    }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("notes.note_not_found", "You have no note `{id}`.").with_param("id", id)
}

/// Những gì audit cần biết về một ghi chú.
fn snapshot(note: &Note) -> Value {
    json!({"org_id": note.org_id, "title": note.title, "body": note.body})
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên. Cắt
/// trước để hai database trả về cùng một giá trị.
fn now() -> Timestamp {
    Timestamp::now()
}

/// Bộ đếm thật cho job đối soát: số ghi chú của khách, KỂ CẢ ghi chú trong thùng rác (vẫn tính vào hạn mức tới khi
/// xoá vĩnh viễn).
pub(crate) struct NoteCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for NoteCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        tenant.db().read().find::<Note>().with_deleted().count().await
    }
}
