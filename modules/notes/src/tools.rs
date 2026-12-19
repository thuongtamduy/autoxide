//! Tool MCP của module `notes`. Mỗi tool: một kiểu đầu vào (kiểm như thân JSON của
//! REST), permission như endpoint REST tương ứng, thân là MỘT lời gọi service — không
//! có logic riêng (luật kiến trúc 8).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, SortChoicePageQuery};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{
    CreateNoteRequest, NoteResponse, NoteStatsResponse, TrashedNoteResponse, trashed_page,
};
use crate::listing::{NoteListing, NoteSort};
use crate::permissions::{NOTES_READ, NOTES_WRITE};
use crate::service::{NoteChanges, NoteService};

/// A note to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoteId {
    /// Id of the note.
    id: Uuid,
}

/// Changes to a note; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateNoteInput {
    /// Id of the note.
    id: Uuid,
    /// New title, 1 to 200 characters.
    title: Option<String>,
    /// New text, up to 10000 characters (an installation may set a lower limit).
    body: Option<String>,
    /// The `version` of the note you read. When given, the change is made only if nobody changed the note since;
    /// otherwise the error `precondition_failed` carries the note as it is now. `*` changes it whatever its
    /// version. Omit to overwrite without checking.
    version: Option<String>,
}

/// Paging, sorting and search of the list of notes: the query parameters of `GET /api/v1/notes`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListNotesInput {
    /// Maximum number of notes to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `asc` or `desc`. Defaults to newest first for `created` and `updated`, A to Z for `title`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching notes) on the first page.
    count: Option<bool>,
    /// What to sort by: `created` (the default), `updated` or `title`.
    sort: Option<String>,
    /// Only notes whose title contains this text, ignoring case; at most 200 characters. Without `notes.read_personal`
    /// and with a scope wider than `own`, only your own notes are searched.
    q: Option<String>,
}

impl ListNotesInput {
    fn parse(self) -> Result<(NoteListing, autoxide_kernel::pagination::PageRequest), Error> {
        let page = SortChoicePageQuery::new(
            self.limit.map(|limit| limit.to_string()),
            self.cursor,
            self.order,
        )
        .with_count(self.count.unwrap_or(false));
        let sort = self.sort.as_deref().map(NoteSort::from_name).transpose()?;
        NoteListing::parse(sort, self.q, page)
    }
}

pub(crate) fn all(service: &Arc<NoteService>) -> Vec<Tool> {
    // Mỗi tool giữ một bản `Arc` của service (clone `Arc` chỉ tăng bộ đếm tham chiếu).
    let (list, get, create, update, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let (trash, restore, purge, stats) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_notes",
            "List the notes in your scope, newest created first unless `sort` says otherwise; `q` searches titles; \
             follow `pagination.next_cursor` for more. Other people's notes reached through your scope are masked \
             without `notes.read_personal`.",
            move |tenant: TenantContext, principal: Principal, input: ListNotesInput| {
                let service = list.clone();
                async move {
                    let (listing, request) = input.parse()?;
                    let page = service.list(&tenant, &principal, &listing, &request).await?;
                    Ok::<Page<NoteResponse>, Error>(page.map(NoteResponse::from))
                }
            },
        )
        .requires(NOTES_READ)
        .read_only(),
        Tool::new(
            "get_note",
            "Get a note in your scope.",
            move |tenant: TenantContext, principal: Principal, input: NoteId| {
                let service = get.clone();
                async move {
                    let viewed = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(NoteResponse::from(viewed.note))
                }
            },
        )
        .requires(NOTES_READ)
        .read_only(),
        // Tool mẫu của elicitation: thiếu tiêu đề thì client có form hỏi người dùng thay vì báo lỗi.
        Tool::new(
            "create_note",
            "Create a note. Titles are unique among your notes.",
            move |tenant: TenantContext, principal: Principal, input: CreateNoteRequest| {
                let service = create.clone();
                async move {
                    let note = service.create(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(NoteResponse::from(note))
                }
            },
        )
        .requires(NOTES_WRITE)
        .asks_for(&["title"], "What should the note be called?"),
        Tool::new(
            "update_note",
            "Change the title or text of a note in your scope. Send the `version` you read so that you do not \
             overwrite a change someone else made since (`precondition_failed`).",
            move |tenant: TenantContext, principal: Principal, input: UpdateNoteInput| {
                let service = update.clone();
                async move {
                    let changes = NoteChanges { title: input.title, body: input.body };
                    // Cùng kiểm phiên bản như `If-Match` của REST (`version` thiếu = không kiểm), cùng lỗi 412.
                    let expected = match &input.version {
                        Some(version) => IfMatch::from_value(version).expected()?,
                        None => None,
                    };
                    let viewed =
                        service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(NoteResponse::from(viewed.note))
                }
            },
        )
        .idempotent()
        .requires(NOTES_WRITE),
        Tool::new(
            "get_note_stats",
            "Word and character counts of a note in your scope. Experimental: behind the feature flag `notes.stats`; \
             while it is off for you the error is `feature_flag_off`.",
            move |tenant: TenantContext, principal: Principal, input: NoteId| {
                let service = stats.clone();
                async move {
                    // `Box::pin`: như handler REST, cắt chuỗi layout của future lồng sâu.
                    let counts = Box::pin(service.stats(&tenant, &principal, input.id)).await?;
                    Ok::<_, Error>(NoteStatsResponse::from(counts))
                }
            },
        )
        .requires(NOTES_READ)
        .read_only(),
        Tool::new(
            "delete_note",
            "Move a note in your scope to the trash. Restore it with `restore_note` until the daily purge \
             deletes it for good (30 days by default).",
            move |tenant: TenantContext, principal: Principal, input: NoteId| {
                let service = delete.clone();
                async move {
                    service.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(serde_json::json!({ "deleted": input.id }))
                }
            },
        )
        .idempotent()
        .requires(NOTES_WRITE),
        Tool::new(
            "list_trashed_notes",
            "List the notes in the trash in your scope, with when each is deleted for good; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = trash.clone();
                async move {
                    let page = service.list_trash(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<TrashedNoteResponse>, Error>(trashed_page(&service, page))
                }
            },
        )
        .requires(NOTES_READ)
        .read_only(),
        Tool::new(
            "restore_note",
            "Restore a note from the trash.",
            move |tenant: TenantContext, principal: Principal, input: NoteId| {
                let service = restore.clone();
                async move {
                    let viewed = service.restore(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(NoteResponse::from(viewed.note))
                }
            },
        )
        .requires(NOTES_WRITE),
        Tool::new(
            "purge_note",
            "Delete a note in the trash for good. It cannot be restored.",
            move |tenant: TenantContext, principal: Principal, input: NoteId| {
                let service = purge.clone();
                async move {
                    service.purge(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(serde_json::json!({ "purged": input.id }))
                }
            },
        )
        .requires(NOTES_WRITE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}
