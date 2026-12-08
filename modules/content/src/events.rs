//! Event module `content` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module
//! (audit ghi "trước / sau"); event đổi bản công khai thêm `published` với đủ dữ liệu để
//! website làm mới cache. Event ghi CÙNG transaction với thay đổi.

use std::collections::BTreeMap;

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) const ENTRY_CREATED: EventInfo = EventInfo::of::<EntryCreated>(
    "A post or page was created as a draft (also a new translation).",
)
.about_unit();
pub(crate) const ENTRY_UPDATED: EventInfo =
    EventInfo::of::<EntryUpdated>("The draft of a post or page changed.").about_unit();
pub(crate) const ENTRY_PUBLISHED: EventInfo = EventInfo::of::<EntryPublished>(
    "A post or page was published, or its published version replaced.",
)
.about_unit();
pub(crate) const ENTRY_UNPUBLISHED: EventInfo =
    EventInfo::of::<EntryUnpublished>("A post or page was taken down; it is a draft again.")
        .about_unit();
pub(crate) const ENTRY_ARCHIVED: EventInfo = EventInfo::of::<EntryArchived>(
    "A post or page was taken down for good; its address answers 410.",
)
.about_unit();
pub(crate) const ENTRY_UNARCHIVED: EventInfo =
    EventInfo::of::<EntryUnarchived>("An archived post or page was brought back as a draft.")
        .about_unit();
pub(crate) const ENTRY_DELETED: EventInfo =
    EventInfo::of::<EntryDeleted>("A post or page was deleted.").about_unit();
pub(crate) const ENTRY_MOVED: EventInfo = EventInfo::of::<EntryMoved>(
    "A page moved under another parent; its address and those of its subpages may have changed.",
)
.about_unit();
pub(crate) const ENTRY_RESTORED: EventInfo =
    EventInfo::of::<EntryRestored>("A revision was copied back into the draft of a post or page.")
        .about_unit();
pub(crate) const REVIEW_REQUESTED: EventInfo = EventInfo::of::<ReviewRequested>(
    "The writer of a draft (often an AI agent) asked a person to review and publish it.",
)
.about_unit();
pub(crate) const REVIEW_WITHDRAWN: EventInfo =
    EventInfo::of::<ReviewWithdrawn>("A review request was withdrawn.").about_unit();
pub(crate) const TRANSLATION_REQUESTED: EventInfo = EventInfo::of::<TranslationRequested>(
    "An AI translation of a post or page was asked for; it runs in the background.",
)
.about_unit();
pub(crate) const TRANSLATION_SUCCEEDED: EventInfo = EventInfo::of::<TranslationSucceeded>(
    "An AI translation finished; the translation's draft was created or updated (never published).",
)
.about_unit();
pub(crate) const TRANSLATION_FAILED: EventInfo = EventInfo::of::<TranslationFailed>(
    "An AI translation could not be made; the request records why (`error_code`).",
)
.about_unit();
pub(crate) const SCHEDULE_CREATED: EventInfo =
    EventInfo::of::<ScheduleCreated>("Publishing or unpublishing was scheduled.").about_unit();
pub(crate) const SCHEDULE_CANCELED: EventInfo =
    EventInfo::of::<ScheduleCanceled>("A schedule was canceled.").about_unit();
pub(crate) const SCHEDULE_FAILED: EventInfo =
    EventInfo::of::<ScheduleFailed>("A schedule could not run.").about_unit();
pub(crate) const TERM_CHANGED: EventInfo =
    EventInfo::of::<TermChanged>("A category or tag was created, changed or deleted.")
        .about_tenant();
pub(crate) const AUTHOR_CHANGED: EventInfo =
    EventInfo::of::<AuthorChanged>("An author profile was created, changed or deleted.")
        .about_tenant();
pub(crate) const REDIRECT_CHANGED: EventInfo =
    EventInfo::of::<RedirectChanged>("A redirect was created, changed or deleted by hand.")
        .about_tenant();
pub(crate) const PLACEMENT_CHANGED: EventInfo = EventInfo::of::<PlacementChanged>(
    "A display placement for banners was created, changed or deleted.",
)
.about_tenant();
pub(crate) const THEME_CHANGED: EventInfo = EventInfo::of::<ThemeChanged>(
    "The theme of a website (colors, fonts, spacing, logo) was changed.",
)
.about_unit();
pub(crate) const SHARED_SECTION_CHANGED: EventInfo = EventInfo::of::<SharedSectionChanged>(
    "A shared section was created, changed (every page using it changes too; `pages` counts them) or deleted.",
)
.about_unit();
pub(crate) const TYPE_CHANGED: EventInfo = EventInfo::of::<TypeChanged>(
    "A custom content type was created, changed (also switched off) or deleted.",
)
.about_unit();
pub(crate) const AI_DRAFT_READY: EventInfo = EventInfo::of::<AiDraftReady>(
    "An AI request on a page finished: its result is a new draft (never published); `revision_id` holds it.",
)
.about_unit();
pub(crate) const BANNER_CHANGED: EventInfo = EventInfo::of::<BannerChanged>(
    "A banner was created, changed, reordered, archived (also when the promotion it links to ended) or deleted; a reorder names the unit (`org_id`) only when every banner of the placement belongs to one.",
)
.about_unit();

/// A post or page, as events tell it: no body (too large), only its word count.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntrySnapshot {
    /// The organization unit that owns the entry; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// `post`, `page` or the key of a custom content type.
    pub kind: String,
    /// The entry's language.
    pub locale: String,
    /// `draft`, `published` or `archived`.
    pub status: String,
    pub title: String,
    pub slug: String,
    /// The page above it; `null`: none.
    pub parent_id: Option<Uuid>,
    pub excerpt: String,
    /// How many words the body has.
    pub word_count: i32,
    /// The media item shown with the entry; `null`: none.
    pub featured_media_id: Option<Uuid>,
    pub meta_title: String,
    pub meta_description: String,
    /// Whether search engines are asked not to index it.
    pub noindex: bool,
    /// Whether AI wrote the entry.
    pub ai_generated: bool,
    /// Whether AI helped write the entry.
    pub ai_assisted: bool,
    /// Only in `after` of `content.entry_created` for a translation: the entry it translates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_of: Option<Uuid>,
    /// Only in `after` of `content.entry_restored`: the revision copied back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<Uuid>,
    /// Only in `content.review_requested` and `content.review_withdrawn`: when a review was
    /// asked for; `null`: no review is pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_requested_at: Option<Option<Timestamp>>,
}

/// What a website needs to refresh its cache after the published version of an entry changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublishedChange {
    /// The entry.
    pub entry_id: Uuid,
    /// `post`, `page` or the key of a custom content type.
    pub kind: String,
    /// The entry's language.
    pub locale: String,
    /// The group of entries that are translations of each other.
    pub translation_group_id: Uuid,
    /// The entry's address now; `null`: it is no longer public.
    pub path: Option<String>,
    /// Every old address affected, subpages included.
    pub stale_paths: Vec<String>,
    /// Subpages whose address changed too.
    pub moved_subpages: Vec<MovedSubpage>,
}

/// A subpage whose address changed with its parent.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MovedSubpage {
    /// The subpage.
    pub entry_id: Uuid,
    /// Its address before.
    pub old_path: String,
    /// Its address now.
    pub path: String,
}

/// An entry before and after, plus `published` when its public version changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryChange {
    /// The entry before; absent when it was created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<EntrySnapshot>,
    /// The entry after; absent when it was deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<EntrySnapshot>,
    /// Present when the public version changed: what a website must refresh.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<PublishedChange>,
}

// Hai kiểu riêng (trường bắt buộc khác nhau) để các nhánh `oneOf` của `EntryUpdated` không khớp chồng nhau.
/// The categories and tags of an entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermLinks {
    /// The organization unit that owns the entry; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The categories and tags, in order.
    pub term_ids: Vec<Uuid>,
}

/// The authors of an entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorLinks {
    /// The organization unit that owns the entry; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The authors, in order.
    pub author_ids: Vec<Uuid>,
}

/// The categories and tags, or the authors, of an entry changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryLinksChange<L> {
    /// The links before.
    pub before: L,
    /// The links after.
    pub after: L,
    /// Present when the entry is published: what a website must refresh.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<PublishedChange>,
}

/// Payload of `content.entry_updated`: the draft before and after, or only the links that changed.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum EntryUpdated {
    /// The draft changed.
    Draft(Box<Change<EntrySnapshot>>),
    /// Its categories and tags changed.
    Terms(Box<EntryLinksChange<TermLinks>>),
    /// Its authors changed.
    Authors(Box<EntryLinksChange<AuthorLinks>>),
}

/// An AI translation request, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TranslationSnapshot {
    /// The request.
    pub request_id: Uuid,
    /// The organization unit that owns the source entry; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The entry translated.
    pub source_entry_id: Uuid,
    /// The revision of it translated.
    pub source_revision_id: Uuid,
    /// The language translated into.
    pub target_locale: String,
    /// `queued`, `running`, `succeeded` or `failed`.
    pub status: String,
    /// Why it failed; `null` otherwise.
    pub error_code: Option<String>,
    /// The translation's draft; `null` until it succeeds.
    pub result_entry_id: Option<Uuid>,
}

/// A scheduled publish or unpublish, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleSnapshot {
    /// The schedule.
    pub schedule_id: Uuid,
    /// The organization unit of the scheduled entry; `null`: none, or the entry is gone.
    pub org_id: Option<Uuid>,
    /// `publish` or `unpublish`.
    pub action: String,
    /// When it runs.
    pub run_at: Timestamp,
    /// `scheduled`, `done`, `canceled` or `failed`.
    pub status: String,
    /// Why it failed; `null` otherwise.
    pub error_code: Option<String>,
    /// The revision to publish; `null`: the draft at that time.
    pub revision_id: Option<Uuid>,
}

/// A category or tag, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSnapshot {
    /// `category` or `tag`.
    pub taxonomy: String,
    /// The parent category; `null`: none.
    pub parent_id: Option<Uuid>,
    /// Its name in each language.
    pub names: Vec<TermName>,
}

/// The name of a category or tag in one language.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermName {
    pub locale: String,
    pub name: String,
    pub slug: String,
}

/// An author profile, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorSnapshot {
    /// The user account behind the profile; `null`: none.
    pub user_id: Option<Uuid>,
    pub display_name: String,
    pub slug: String,
    /// The avatar's media item; `null`: none.
    pub avatar_media_id: Option<Uuid>,
    pub website_url: String,
}

/// A redirect, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedirectSnapshot {
    /// The organization unit whose website (and those of the units below it) the redirect serves.
    pub org_id: Option<Uuid>,
    pub locale: String,
    /// The old address.
    pub from_path: String,
    /// The entry it points to; `null` when it points to a URL or nowhere.
    pub to_entry_id: Option<Uuid>,
    /// The URL it points to; `null` when it points to an entry or nowhere.
    pub to_url: Option<String>,
    /// The HTTP status it answers with (301, 302, 307, 308 or 410).
    pub status_code: i32,
    /// `manual`, `moved` or `gone`: how the redirect came to be.
    pub source: String,
}

/// A display placement for banners, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlacementSnapshot {
    pub key: String,
    /// How its banners are shown.
    pub display: String,
    pub active: bool,
}

/// One part of a website's look that `content.theme_changed` tells about.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum ThemeSnapshot {
    /// The website's base theme.
    Tokens(ThemeTokens),
    /// A theme variant (`kind: variant`).
    Variant(VariantSnapshot),
    /// A website region (`kind: region`).
    Region(RegionSnapshot),
}

/// The base theme of a website.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ThemeTokens {
    /// The organization unit whose website it is.
    pub org_id: Uuid,
    /// The design tokens set.
    pub tokens: BTreeMap<String, Value>,
}

/// A theme variant of a website.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VariantSnapshot {
    /// Always `variant`.
    pub kind: &'static str,
    /// The variant.
    pub id: Uuid,
    /// The organization unit whose website it is.
    pub org_id: Uuid,
    pub name: String,
    pub status: String,
}

/// A region (header, footer…) of a website that was saved or published.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RegionSnapshot {
    /// Always `region`.
    pub kind: &'static str,
    /// The region.
    pub id: Uuid,
    /// The organization unit whose website it is.
    pub org_id: Uuid,
    /// Which region (e.g. `header`).
    pub region: String,
    pub locale: String,
    /// The theme variant it belongs to (empty: the base theme).
    pub variant_slot: String,
    /// `draft` (saved) or `published`.
    pub state: &'static str,
}

/// A shared section, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SharedSectionSnapshot {
    /// The section.
    pub id: Uuid,
    pub name: String,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// Only in `after`: how many pages use the section (they change with it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u64>,
}

/// A custom content type, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TypeSnapshot {
    /// The type.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    pub key: String,
    /// Whether it is switched on.
    pub active: bool,
    /// Whether its entries have their own address.
    pub routable: bool,
    /// The address prefix of its entries; `null`: none.
    pub path_prefix: Option<String>,
}

/// A finished AI request on a page.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AiDraft {
    /// The AI request.
    pub turn_id: Uuid,
    /// The page.
    pub entry_id: Uuid,
    /// The organization unit that owns the page; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// What was asked for.
    pub kind: String,
    /// The revision holding the new draft.
    pub revision_id: Option<Uuid>,
}

/// A banner, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerSnapshot {
    /// The placement showing it.
    pub placement_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    pub locale: String,
    /// `draft`, `active` or `archived`.
    pub status: String,
    /// What the banner links to.
    pub link_kind: String,
    /// When it starts showing; `null`: now.
    pub starts_at: Option<Timestamp>,
    /// When it stops showing; `null`: never.
    pub ends_at: Option<Timestamp>,
}

/// A banner's status before it was archived.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerStatus {
    /// The organization unit that owns it.
    pub org_id: Uuid,
    pub status: String,
}

/// A banner's status after it was archived, and why.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerArchivedStatus {
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// `archived`.
    pub status: String,
    /// `link_target_ended`.
    pub reason: &'static str,
}

// Kiểu riêng, `before` / `after` / `reason` bắt buộc: không khớp chồng nhánh `Banner` trong `oneOf`.
/// A banner was archived because the promotion it links to ended.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerArchived {
    pub before: BannerStatus,
    pub after: BannerArchivedStatus,
}

/// The new order of the banners of a placement.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerOrder {
    /// The placement's key.
    pub placement: String,
    /// The unit every banner of the placement belongs to; `null`: more than one.
    pub org_id: Option<Uuid>,
    /// The banners, in their new order.
    pub order: Vec<Uuid>,
}

/// The banners of a placement were reordered (`after` only).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannersReordered {
    /// The new order.
    pub after: BannerOrder,
}

/// Payload of `content.banner_changed`.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum BannerChanged {
    /// A banner was created, changed or deleted.
    Banner(Box<Change<BannerSnapshot>>),
    /// A banner was archived because the promotion it links to ended.
    Archived(BannerArchived),
    /// The banners of a placement were reordered.
    Reordered(BannersReordered),
}

/// Một loại event có payload là kiểu `$payload` bọc một lớp (newtype: JSON và schema là của nó).
macro_rules! event {
    ($kind:ident, $payload:ty, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`: the record before and after.")]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(EntryCreated, Change<EntrySnapshot>, "content.entry_created");
event!(EntryPublished, EntryChange, "content.entry_published");
event!(EntryUnpublished, EntryChange, "content.entry_unpublished");
event!(EntryArchived, EntryChange, "content.entry_archived");
event!(EntryUnarchived, Change<EntrySnapshot>, "content.entry_unarchived");
event!(EntryDeleted, EntryChange, "content.entry_deleted");
event!(EntryMoved, EntryChange, "content.entry_moved");
event!(EntryRestored, Change<EntrySnapshot>, "content.entry_restored");
event!(ReviewRequested, Change<EntrySnapshot>, "content.review_requested");
event!(ReviewWithdrawn, Change<EntrySnapshot>, "content.review_withdrawn");
event!(TranslationRequested, Change<TranslationSnapshot>, "content.translation_requested");
event!(TranslationSucceeded, Change<TranslationSnapshot>, "content.translation_succeeded");
event!(TranslationFailed, Change<TranslationSnapshot>, "content.translation_failed");
event!(ScheduleCreated, Change<ScheduleSnapshot>, "content.schedule_created");
event!(ScheduleCanceled, Change<ScheduleSnapshot>, "content.schedule_canceled");
event!(ScheduleFailed, Change<ScheduleSnapshot>, "content.schedule_failed");
event!(TermChanged, Change<TermSnapshot>, "content.term_changed");
event!(AuthorChanged, Change<AuthorSnapshot>, "content.author_changed");
event!(RedirectChanged, Change<RedirectSnapshot>, "content.redirect_changed");
event!(PlacementChanged, Change<PlacementSnapshot>, "content.placement_changed");
event!(ThemeChanged, Change<ThemeSnapshot>, "content.theme_changed");
event!(SharedSectionChanged, Change<SharedSectionSnapshot>, "content.shared_section_changed");
event!(TypeChanged, Change<TypeSnapshot>, "content.type_changed");
event!(AiDraftReady, Change<AiDraft>, "content.ai_draft_ready");

impl Event for EntryUpdated {
    const NAME: &'static str = "content.entry_updated";
}

impl Event for BannerChanged {
    const NAME: &'static str = "content.banner_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        ENTRY_CREATED,
        ENTRY_UPDATED,
        ENTRY_PUBLISHED,
        ENTRY_UNPUBLISHED,
        ENTRY_ARCHIVED,
        ENTRY_UNARCHIVED,
        ENTRY_DELETED,
        ENTRY_MOVED,
        ENTRY_RESTORED,
        REVIEW_REQUESTED,
        REVIEW_WITHDRAWN,
        TRANSLATION_REQUESTED,
        TRANSLATION_SUCCEEDED,
        TRANSLATION_FAILED,
        SCHEDULE_CREATED,
        SCHEDULE_CANCELED,
        SCHEDULE_FAILED,
        TERM_CHANGED,
        AUTHOR_CHANGED,
        REDIRECT_CHANGED,
        PLACEMENT_CHANGED,
        THEME_CHANGED,
        SHARED_SECTION_CHANGED,
        TYPE_CHANGED,
        AI_DRAFT_READY,
        BANNER_CHANGED,
    ]
}

/// Chủ thể (subject) của event về mục `id`.
pub(crate) fn entry_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("content.entry:{id}"))
}

/// Chủ thể của event về tài nguyên `kind` (`term`, `author`, `redirect`, `schedule`).
pub(crate) fn subject(kind: &str, id: uuid::Uuid) -> Option<String> {
    Some(format!("content.{kind}:{id}"))
}

/// Event của module, kèm câu "hoạt động gần đây" (bước 51 P5) cho những event người dùng cần thấy.
pub(crate) fn with_activity() -> Vec<EventInfo> {
    all()
        .into_iter()
        .map(|event| match event.name() {
            "content.entry_created" => event.activity(
                "{actor} created the draft “{title}”",
                crate::permissions::CONTENT_READ.permission(),
            ),
            // Stream SSE (bước 40 P5): website / giao diện làm mới khi bài lên.
            "content.entry_published" => event
                .activity(
                    "{actor} published “{title}”",
                    crate::permissions::CONTENT_READ.permission(),
                )
                .streamable(crate::permissions::CONTENT_READ.permission()),
            "content.entry_unpublished" => event.activity(
                "{actor} took down “{title}”",
                crate::permissions::CONTENT_READ.permission(),
            ),
            "content.review_requested" => event.activity(
                "{actor} asked for a review of “{title}”",
                crate::permissions::CONTENT_READ.permission(),
            ),
            _ => event,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(org_id: Option<Uuid>) -> EntrySnapshot {
        EntrySnapshot {
            org_id,
            kind: "page".into(),
            locale: "vi".into(),
            status: "draft".into(),
            title: "T".into(),
            slug: "t".into(),
            parent_id: None,
            excerpt: String::new(),
            word_count: 3,
            featured_media_id: None,
            meta_title: String::new(),
            meta_description: String::new(),
            noindex: false,
            ai_generated: true,
            ai_assisted: false,
            translation_of: None,
            restored_from: None,
            review_requested_at: None,
        }
    }

    fn entry_json(org_id: Option<Uuid>) -> Value {
        json!({
            "org_id": org_id, "kind": "page", "locale": "vi", "status": "draft", "title": "T",
            "slug": "t", "parent_id": null, "excerpt": "", "word_count": 3,
            "featured_media_id": null, "meta_title": "", "meta_description": "", "noindex": false,
            "ai_generated": true, "ai_assisted": false,
        })
    }

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi_cua_muc() {
        let (unit, id, group, child, source) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let created = EntryCreated(Change::created(EntrySnapshot {
            translation_of: Some(source),
            ..entry(None)
        }));
        let mut after = entry_json(None);
        after["translation_of"] = json!(source);
        assert_eq!(serde_json::to_value(&created).unwrap(), json!({"after": after}));

        // Bài vừa đăng: `published` có đủ đường dẫn mới, đường dẫn cũ và trang con đổi chỗ.
        let published = EntryPublished(EntryChange {
            before: Some(entry(Some(unit))),
            after: Some(entry(Some(unit))),
            published: Some(PublishedChange {
                entry_id: id,
                kind: "page".into(),
                locale: "vi".into(),
                translation_group_id: group,
                path: Some("/moi".into()),
                stale_paths: vec!["/cu".into(), "/cu/con".into()],
                moved_subpages: vec![MovedSubpage {
                    entry_id: child,
                    old_path: "/cu/con".into(),
                    path: "/moi/con".into(),
                }],
            }),
        });
        assert_eq!(
            serde_json::to_value(&published).unwrap(),
            json!({
                "before": entry_json(Some(unit)),
                "after": entry_json(Some(unit)),
                "published": {
                    "entry_id": id, "kind": "page", "locale": "vi", "translation_group_id": group,
                    "path": "/moi", "stale_paths": ["/cu", "/cu/con"],
                    "moved_subpages": [{"entry_id": child, "old_path": "/cu/con", "path": "/moi/con"}],
                },
            })
        );
        // Xoá bài đang công khai: `path` là `null`, không vắng.
        let deleted = EntryDeleted(EntryChange {
            before: Some(entry(None)),
            after: None,
            published: Some(PublishedChange {
                entry_id: id,
                kind: "page".into(),
                locale: "vi".into(),
                translation_group_id: group,
                path: None,
                stale_paths: vec!["/cu".into()],
                moved_subpages: Vec::new(),
            }),
        });
        assert_eq!(
            serde_json::to_value(&deleted).unwrap(),
            json!({
                "before": entry_json(None),
                "published": {
                    "entry_id": id, "kind": "page", "locale": "vi", "translation_group_id": group,
                    "path": null, "stale_paths": ["/cu"], "moved_subpages": [],
                },
            })
        );
        // Không đổi bản công khai: không có khoá `published`.
        let archived = EntryArchived(EntryChange {
            before: Some(entry(None)),
            after: Some(entry(None)),
            published: None,
        });
        assert_eq!(
            serde_json::to_value(&archived).unwrap(),
            json!({"before": entry_json(None), "after": entry_json(None)})
        );

        // Rút yêu cầu duyệt: `review_requested_at` có mặt, giá trị `null`.
        let at = Timestamp::UNIX_EPOCH;
        let withdrawn = ReviewWithdrawn(Change::updated(
            EntrySnapshot { review_requested_at: Some(Some(at)), ..entry(None) },
            EntrySnapshot { review_requested_at: Some(None), ..entry(None) },
        ));
        let (mut before, mut after) = (entry_json(None), entry_json(None));
        before["review_requested_at"] = json!(at);
        after["review_requested_at"] = Value::Null;
        assert_eq!(
            serde_json::to_value(&withdrawn).unwrap(),
            json!({"before": before, "after": after})
        );

        // Đổi danh mục / thẻ của bài: hình dạng riêng của `content.entry_updated`.
        let links = EntryUpdated::Terms(Box::new(EntryLinksChange {
            before: TermLinks { org_id: None, term_ids: vec![] },
            after: TermLinks { org_id: None, term_ids: vec![child] },
            published: None,
        }));
        assert_eq!(
            serde_json::to_value(&links).unwrap(),
            json!({
                "before": {"org_id": null, "term_ids": []},
                "after": {"org_id": null, "term_ids": [child]},
            })
        );
        let draft = EntryUpdated::Draft(Box::new(Change::updated(entry(None), entry(None))));
        assert_eq!(
            serde_json::to_value(&draft).unwrap(),
            json!({"before": entry_json(None), "after": entry_json(None)})
        );
    }

    #[test]
    fn json_tren_day_khong_doi_cua_giao_dien_va_banner() {
        let (unit, id) = (Uuid::now_v7(), Uuid::now_v7());
        let region = ThemeChanged(Change::created(ThemeSnapshot::Region(RegionSnapshot {
            kind: "region",
            id,
            org_id: unit,
            region: "header".into(),
            locale: "vi".into(),
            variant_slot: String::new(),
            state: "draft",
        })));
        assert_eq!(
            serde_json::to_value(&region).unwrap(),
            json!({"after": {
                "kind": "region", "id": id, "org_id": unit, "region": "header", "locale": "vi",
                "variant_slot": "", "state": "draft",
            }})
        );
        let tokens = ThemeChanged(Change::created(ThemeSnapshot::Tokens(ThemeTokens {
            org_id: unit,
            tokens: BTreeMap::from([("color.primary".to_owned(), json!("#000"))]),
        })));
        assert_eq!(
            serde_json::to_value(&tokens).unwrap(),
            json!({"after": {"org_id": unit, "tokens": {"color.primary": "#000"}}})
        );

        let archived = BannerChanged::Archived(BannerArchived {
            before: BannerStatus { org_id: unit, status: "active".into() },
            after: BannerArchivedStatus {
                org_id: unit,
                status: "archived".into(),
                reason: "link_target_ended",
            },
        });
        assert_eq!(
            serde_json::to_value(&archived).unwrap(),
            json!({
                "before": {"org_id": unit, "status": "active"},
                "after": {"org_id": unit, "status": "archived", "reason": "link_target_ended"},
            })
        );
        let reordered = BannerChanged::Reordered(BannersReordered {
            after: BannerOrder { placement: "home".into(), org_id: None, order: vec![id] },
        });
        assert_eq!(
            serde_json::to_value(&reordered).unwrap(),
            json!({"after": {"placement": "home", "org_id": null, "order": [id]}})
        );
        let section = SharedSectionChanged(Change::updated(
            SharedSectionSnapshot { id, name: "A".into(), org_id: unit, pages: None },
            SharedSectionSnapshot { id, name: "B".into(), org_id: unit, pages: Some(2) },
        ));
        assert_eq!(
            serde_json::to_value(&section).unwrap(),
            json!({
                "before": {"id": id, "name": "A", "org_id": unit},
                "after": {"id": id, "name": "B", "org_id": unit, "pages": 2},
            })
        );
    }
}
