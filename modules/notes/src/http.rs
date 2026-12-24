//! Endpoint REST của module `notes`, dưới `/api/v1/notes`. Handler chỉ: lấy dữ liệu vào
//! → kiểm permission → gọi service → trả envelope (`Data`, `Page`; lỗi là `Problem`).
//! Mọi route đăng ký qua `routes!` để có tài liệu OpenAPI (luật kiến trúc 6).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::Trashed;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, SortChoicePageQuery};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
// Nâng cao, hạng thử nghiệm (feature `unstable`): đồng bộ ngoại tuyến (docs/MODULE_GUIDE.md, "Experimental parts of the sample").
use autoxide_kernel::unstable::sync::{ChangesQuery, SyncChange};
use autoxide_kernel::version::{IfMatch, Masked, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::listing::{NoteListing, NoteSort};
use crate::permissions::{NOTES_READ, NOTES_WRITE};
use crate::personal::Viewed;
use crate::service::{NewNote, Note, NoteChanges, NoteService, NoteStats};

pub(crate) fn routes(service: Arc<NoteService>) -> Routes {
    routes![
        list_notes,
        create_note,
        list_note_changes,
        list_trashed_notes,
        get_note,
        get_note_stats,
        update_note,
        delete_note,
        restore_note,
        purge_note
    ]
    .with_state(service)
}

/// A note in the trash: the note as it was, and when it goes away for good.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TrashedNoteResponse {
    note: NoteResponse,
    trash: Trashed,
}

impl TrashedNoteResponse {
    pub(crate) fn new(service: &NoteService, note: Note) -> Option<Self> {
        let trash = service.trash().trashed(note.deleted_at, note.deleted_by)?;
        Some(TrashedNoteResponse { note: note.into(), trash })
    }
}

/// One page of trashed notes as responses (a live note, which `only_deleted` never returns, is left out).
pub(crate) fn trashed_page(service: &NoteService, page: Page<Note>) -> Page<TrashedNoteResponse> {
    let pagination = page.pagination;
    let data = page.data.into_iter().filter_map(|note| TrashedNoteResponse::new(service, note));
    Page { data: data.collect(), pagination }
}

/// A note.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct NoteResponse {
    id: Uuid,
    /// The organization unit the note belongs to; the root unit has the id of the tenant.
    org_id: Uuid,
    /// Unique among the notes of one user. Personal data: `•••` when you reach someone else's note through your scope
    /// without `notes.read_personal`.
    #[schema(example = "Shopping list", extensions(("x-data-class" = json!("personal"))))]
    title: String,
    /// Text of the note. Personal data, masked like `title`.
    #[schema(example = "Milk, eggs, bread.", extensions(("x-data-class" = json!("personal"))))]
    body: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the note (it changes with every edit): the `ETag` of the REST responses. Send it back as `version`
    /// of the MCP tool `update_note` to change the note only if nobody changed it since you read it.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Note> for NoteResponse {
    fn from(note: Note) -> Self {
        NoteResponse {
            id: note.id,
            org_id: note.org_id,
            title: note.title,
            body: note.body,
            created_at: note.created_at,
            updated_at: note.updated_at,
            version: autoxide_kernel::version::etag(note.updated_at).trim_matches('"').to_owned(),
        }
    }
}

/// The note as the reader may see it; a masked one has its own `ETag` (`…-masked`, accepted by `If-Match`).
fn masked(viewed: Viewed) -> Masked<Tagged<NoteResponse>> {
    let version = viewed.note.updated_at;
    Masked::new(viewed.masked, Tagged { version, data: viewed.note.into() })
}

/// A new note.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateNoteRequest {
    /// Title, 1 to 200 characters; unique among your notes.
    #[schema(example = "Shopping list")]
    title: String,
    /// Text of the note, up to 10000 characters (an installation may set a lower limit).
    #[serde(default)]
    body: String,
    /// The organization unit of the note; you need `notes.write` there. Omit when you work in
    /// one unit only (or for the whole tenant); otherwise `org_required`.
    org_id: Option<Uuid>,
}

impl From<CreateNoteRequest> for NewNote {
    fn from(input: CreateNoteRequest) -> Self {
        NewNote { title: input.title, body: input.body, org_id: input.org_id }
    }
}

/// Changes to a note. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateNoteRequest {
    /// New title, 1 to 200 characters.
    title: Option<String>,
    /// New text, up to 10000 characters (an installation may set a lower limit).
    body: Option<String>,
}

/// Sort and search of the list of notes.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct NoteListQuery {
    /// What to sort by; default `created`. `order` defaults to newest first for `created` and `updated`, A to Z for
    /// `title`.
    #[param(inline)]
    sort: Option<NoteSort>,
    /// Only notes whose title contains this text, ignoring case (`%` and `_` match themselves); at most 200
    /// characters. Empty means no search. Without `notes.read_personal` and with a scope wider than `own`, only your
    /// own notes are searched (and `sort=title` lists only them).
    #[param(example = "shopping")]
    q: Option<String>,
}

/// List the notes in your scope.
///
/// Requires `notes.read`; its scope decides which notes you see (`own`: yours; `unit`, `subtree`:
/// notes of your unit, or of it and the units below; `tenant`: all). Sorted by `sort` (newest created first by
/// default), narrowed by `q`. The title and text of other people's notes you reach through your scope are masked
/// (`•••`) unless you hold `notes.read_personal`; notes you own, and notes shared with you, are never masked.
#[endpoint(
    get,
    path = "/",
    permission = "notes.read",
    params(NoteListQuery, SortChoicePageQuery),
    responses(
        (status = 200, description = "One page of the notes in your scope.", body = Page<NoteResponse>),
        (status = 422, description = "A paging, `sort` or `q` parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_notes(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(list): Query<NoteListQuery>,
    Query(page): Query<SortChoicePageQuery>,
) -> Result<Page<NoteResponse>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    let (listing, request) = NoteListing::parse(list.sort, list.q, page)?;
    let page = service.list(&tenant, &principal, &listing, &request).await?;
    Ok(page.map(NoteResponse::from))
}

/// List the notes changed since your last sync.
///
/// For offline apps (see `GET /api/v1/kernel/sync/resources`): each item is the note as it is
/// now, or `deleted` when it was deleted, left your scope, or a share that gave it to you ended. Keep
/// `pagination.resume_cursor` of the last page (or the `cursor` of the last item you applied) and send
/// it next time; an old cursor answers `410` (`sync_cursor_expired`): load the list again. Requires
/// `notes.read`: you get the notes its scope covers and the notes shared with you (an API key for
/// selected records: only those).
#[endpoint(
    get,
    path = "/changes",
    permission = "notes.read",
    params(ChangesQuery),
    responses(
        (status = 200, description = "The notes changed after `cursor`, oldest change first.", body = Page<SyncChange<NoteResponse>>),
        (status = 410, description = "`cursor` is older than the changes the server keeps; code `sync_cursor_expired`. Load the list again, then ask without `cursor`.", body = Problem),
        (status = 422, description = "`cursor` or `limit` is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_note_changes(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ChangesQuery>,
) -> Result<Page<SyncChange<NoteResponse>>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    let page = service.changes(&tenant, &principal, &query).await?;
    Ok(page.map(|change| change.map(NoteResponse::from)))
}

/// Create a note.
///
/// Requires `notes.write` covering the unit of the note (`org_id`). Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/",
    permission = "notes.write",
    request_body = CreateNoteRequest,
    responses(
        (status = 201, description = "Created.", body = Data<NoteResponse>),
        (status = 403, description = "Missing permission `notes.write` (`permission_denied`), `org_id` is outside your scope (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 409, description = "You already have a note with this title; code `notes.title_taken`.", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or you work in several units and gave no `org_id` (`org_required`).", body = Problem),
    )
)]
async fn create_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateNoteRequest>,
) -> Result<Created<NoteResponse>, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let note = service.create(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/notes/{}", note.id), note.into()))
}

/// Get a note.
///
/// Requires `notes.read` covering the note; a note outside your scope answers 404. Masked like the list, with its own
/// `ETag` (`…-masked`).
#[endpoint(
    get,
    path = "/{id}",
    permission = "notes.read",
    params(("id" = Uuid, Path, description = "Id of the note.")),
    responses(
        (status = 200, description = "The note.", body = Data<NoteResponse>, etag),
        (status = 404, description = "No note with this id in your scope; code `notes.note_not_found`.", body = Problem),
    )
)]
async fn get_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<NoteResponse>>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    let viewed = service.get(&tenant, &principal, id).await?;
    Ok(masked(viewed))
}

/// Word and character counts of a note.
///
/// Experimental, behind the feature flag `notes.stats`: while it is off for you the endpoint answers 404
/// `feature_flag_off`, as if it did not exist (see `GET /api/v1/me/feature-flags`). Requires `notes.read` covering the
/// note.
#[endpoint(
    get,
    path = "/{id}/stats",
    permission = "notes.read",
    params(("id" = Uuid, Path, description = "Id of the note.")),
    responses(
        (status = 200, description = "The counts.", body = Data<NoteStatsResponse>),
        (status = 403, description = "The note is someone else's, reached through your scope, and you lack `notes.read_personal` (`permission_denied`).", body = Problem),
        (status = 404, description = "The feature flag `notes.stats` is off for you (`feature_flag_off`), or no note with this id in your scope (`notes.note_not_found`).", body = Problem),
    )
)]
async fn get_note_stats(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<NoteStatsResponse>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    // `Box::pin`: future của `stats` lồng sâu (flag + truy vấn + phạm vi + quyền); không đóng hộp thì rustc 1.99 (MSRV)
    // vượt giới hạn đệ quy khi tính layout của handler này. Đóng hộp cắt chuỗi layout, khỏi nâng `recursion_limit`
    // (module người dùng tự viết gặp tương tự thì làm cùng cách).
    let stats = Box::pin(service.stats(&tenant, &principal, id)).await?;
    Ok(Data { data: stats.into() })
}

/// Counts of a note's title and text together.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct NoteStatsResponse {
    /// Words, split on whitespace.
    #[schema(example = 4)]
    words: u64,
    /// Characters (Unicode scalar values).
    #[schema(example = 31)]
    characters: u64,
}

impl From<NoteStats> for NoteStatsResponse {
    fn from(stats: NoteStats) -> Self {
        NoteStatsResponse { words: stats.words, characters: stats.characters }
    }
}

/// Change the title or text of a note.
///
/// Requires `notes.write` covering the note; its unit must be active.
#[endpoint(
    patch,
    path = "/{id}",
    permission = "notes.write",
    params(("id" = Uuid, Path, description = "Id of the note."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateNoteRequest,
    responses(
        (status = 200, description = "The note after the change.", body = Data<NoteResponse>, etag),
        (status = 403, description = "Missing permission `notes.write` (`permission_denied`), it does not cover this note (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No note with this id in your scope; code `notes.note_not_found`.", body = Problem),
        (status = 409, description = "You already have a note with this title; code `notes.title_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it; code `precondition_failed`. The body's `current` is the note as it is now and `ETag` its version: merge your change and retry with it.", body = Problem),
    )
)]
async fn update_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateNoteRequest>,
) -> Result<Masked<Tagged<NoteResponse>>, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let changes = NoteChanges { title: input.title, body: input.body };
    let expected = if_match.expected()?;
    let viewed = service.update(&tenant, &principal, id, changes, expected).await?;
    Ok(masked(viewed))
}

/// Move a note to the trash.
///
/// The note leaves every list and can be restored (`POST /api/v1/notes/{id}/restore`) until the
/// daily purge deletes it for good, `AUTOXIDE_TRASH_RETENTION_DAYS` days later (30 by default).
/// Requires `notes.write` covering the note; its unit must be active.
#[endpoint(
    delete,
    path = "/{id}",
    permission = "notes.write",
    params(("id" = Uuid, Path, description = "Id of the note.")),
    responses(
        (status = 204, description = "Moved to the trash."),
        (status = 403, description = "Missing permission `notes.write` (`permission_denied`), it does not cover this note (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No note with this id in your scope (or it was already deleted); code `notes.note_not_found`.", body = Problem),
    )
)]
async fn delete_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// List the notes in the trash.
///
/// The deleted notes in your scope of `notes.read`, whoever deleted them, most recently created first unless
/// `order=asc`. Each item tells when the daily purge deletes it for good (`trash.purge_after`). A share does not open the
/// trash: a note shared with you leaves your lists when it is deleted, and comes back if it is restored.
/// Requires `notes.read`.
#[endpoint(
    get,
    path = "/trash",
    permission = "notes.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the trashed notes in your scope.", body = Page<TrashedNoteResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_trashed_notes(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<TrashedNoteResponse>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    let page = service.list_trash(&tenant, &principal, &PageRequest::try_from(query)?).await?;
    Ok(trashed_page(&service, page))
}

/// Restore a note from the trash.
///
/// The note comes back as it was. Requires `notes.write` covering the note; its unit must be
/// active. A trashed note still counts against the note quota, so restoring needs no room in it.
#[endpoint(
    post,
    path = "/{id}/restore",
    permission = "notes.write",
    params(("id" = Uuid, Path, description = "Id of the trashed note.")),
    responses(
        (status = 200, description = "The restored note.", body = Data<NoteResponse>, etag),
        (status = 403, description = "Missing permission `notes.write` (`permission_denied`), it does not cover this note (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No note with this id in the trash in your scope; code `notes.note_not_found`.", body = Problem),
        (status = 409, description = "You have another note with this title now; code `notes.title_taken`. Rename that note first.", body = Problem),
    )
)]
async fn restore_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<NoteResponse>>, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let viewed = service.restore(&tenant, &principal, id).await?;
    Ok(masked(viewed))
}

/// Delete a note in the trash for good.
///
/// It cannot be restored afterwards. Requires `notes.write` covering the note; its unit must be
/// active. A note that is not in the trash answers 404: delete it first. An AI agent's call
/// waits for a person's approval (202).
#[endpoint(
    delete,
    path = "/trash/{id}",
    permission = "notes.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the trashed note.")),
    responses(
        (status = 204, description = "Deleted for good."),
        (status = 403, description = "Missing permission `notes.write` (`permission_denied`), it does not cover this note (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No note with this id in the trash in your scope; code `notes.note_not_found`.", body = Problem),
    )
)]
async fn purge_note(
    State(service): State<Arc<NoteService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    service.purge(&tenant, &principal, id).await?;
    Ok(NoContent)
}
