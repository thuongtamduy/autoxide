//! Event module `media` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module:
//! module `audit` ghi "trước / sau" từ đó. Event ghi CÙNG transaction với thay đổi.

use std::collections::BTreeMap;

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const ITEM_UPLOADED: EventInfo =
    EventInfo::of::<ItemUploaded>("A media item was uploaded.").about_unit();
pub(crate) const ITEM_UPDATED: EventInfo = EventInfo::of::<ItemUpdated>(
    "The details of a media item (name, texts, folder, visibility) changed.",
)
.about_unit();
pub(crate) const ITEM_CONTENT_REPLACED: EventInfo = EventInfo::of::<ItemContentReplaced>(
    "The content of a media item was replaced; its id stayed.",
)
.about_unit();
pub(crate) const ITEM_TRASHED: EventInfo =
    EventInfo::of::<ItemTrashed>("A media item was moved to the trash.").about_unit();
pub(crate) const ITEM_RESTORED: EventInfo =
    EventInfo::of::<ItemRestored>("A media item was restored from the trash.").about_unit();
pub(crate) const ITEM_PURGED: EventInfo =
    EventInfo::of::<ItemPurged>("A media item was deleted for good.").about_unit();
pub(crate) const FOLDER_CREATED: EventInfo =
    EventInfo::of::<FolderCreated>("A media folder was created.").about_tenant();
pub(crate) const FOLDER_UPDATED: EventInfo =
    EventInfo::of::<FolderUpdated>("A media folder was renamed or moved.").about_tenant();
pub(crate) const FOLDER_DELETED: EventInfo =
    EventInfo::of::<FolderDeleted>("An empty media folder was deleted.").about_tenant();
pub(crate) const TAG_UPDATED: EventInfo =
    EventInfo::of::<TagUpdated>("A media tag was renamed.").about_tenant();
pub(crate) const TAG_DELETED: EventInfo =
    EventInfo::of::<TagDeleted>("A media tag was deleted and removed from every item.")
        .about_tenant();

/// A media item, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ItemSnapshot {
    /// The organization unit that owns the item; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The file name shown in the library.
    pub name: String,
    /// The folder holding the item; `null`: the root.
    pub folder_id: Option<Uuid>,
    /// The media type of the content (e.g. `image/png`).
    pub content_type: String,
    /// The size of the content, in bytes.
    pub size: i64,
    /// SHA-256 of the content, in hex.
    pub sha256: String,
    /// Width in pixels (images); `null` otherwise.
    pub width: Option<i32>,
    /// Height in pixels (images); `null` otherwise.
    pub height: Option<i32>,
    /// The text alternative in the default language.
    pub alt: String,
    pub title: String,
    pub caption: String,
    /// Whether the image is decorative (no text alternative needed).
    pub decorative: bool,
    /// Whether the text alternative was suggested by AI.
    pub alt_ai_assisted: bool,
    /// `private` or `public`.
    pub visibility: String,
    /// The version of the content; it changes when the content is replaced.
    pub version_id: Uuid,
    /// When the item went to the trash; `null`: not in the trash.
    pub trashed_at: Option<Timestamp>,
    /// The item's tags. Only in `media.item_uploaded`, and in `media.item_updated` when the
    /// details changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// The text alternatives by language. Only in `media.item_updated` when a translated text
    /// alternative changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alts: Option<BTreeMap<String, String>>,
}

/// A media folder, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FolderSnapshot {
    /// The folder's name.
    pub name: String,
    /// Its parent; `null`: the root.
    pub parent_id: Option<Uuid>,
}

/// A media tag, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TagSnapshot {
    /// The tag's name.
    pub name: String,
    /// Only in `media.tag_deleted`: how many items the tag was removed from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<u64>,
}

/// Một loại event có payload `Change<snapshot>`.
macro_rules! event {
    ($kind:ident, $snapshot:ty, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`: the record before and after.")]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<$snapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(ItemUploaded, ItemSnapshot, "media.item_uploaded");
event!(ItemUpdated, ItemSnapshot, "media.item_updated");
event!(ItemContentReplaced, ItemSnapshot, "media.item_content_replaced");
event!(ItemTrashed, ItemSnapshot, "media.item_trashed");
event!(ItemRestored, ItemSnapshot, "media.item_restored");
event!(ItemPurged, ItemSnapshot, "media.item_purged");
event!(FolderCreated, FolderSnapshot, "media.folder_created");
event!(FolderUpdated, FolderSnapshot, "media.folder_updated");
event!(FolderDeleted, FolderSnapshot, "media.folder_deleted");
event!(TagUpdated, TagSnapshot, "media.tag_updated");
event!(TagDeleted, TagSnapshot, "media.tag_deleted");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        ITEM_UPLOADED,
        ITEM_UPDATED,
        ITEM_CONTENT_REPLACED,
        ITEM_TRASHED,
        ITEM_RESTORED,
        ITEM_PURGED,
        FOLDER_CREATED,
        FOLDER_UPDATED,
        FOLDER_DELETED,
        TAG_UPDATED,
        TAG_DELETED,
    ]
}

/// Chủ thể (subject) của event về item `id`.
pub(crate) fn item_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("media.item:{id}"))
}

/// Chủ thể của event về thư mục `id`.
pub(crate) fn folder_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("media.folder:{id}"))
}

/// Chủ thể của event về nhãn `id`.
pub(crate) fn tag_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("media.tag:{id}"))
}

/// Event của module, kèm câu "hoạt động gần đây" (bước 51 P5) cho những event người dùng cần thấy.
pub(crate) fn with_activity() -> Vec<EventInfo> {
    all()
        .into_iter()
        .map(|event| match event.name() {
            // Stream SSE (bước 40 P5): thư viện media cập nhật ngay.
            "media.item_uploaded" => event
                .activity("{actor} uploaded “{name}”", crate::permissions::MEDIA_READ.permission())
                .streamable(crate::permissions::MEDIA_READ.permission()),
            "media.item_trashed" => event.activity(
                "{actor} moved “{name}” to the trash",
                crate::permissions::MEDIA_READ.permission(),
            ),
            _ => event,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn item(org_id: Option<Uuid>, version_id: Uuid) -> ItemSnapshot {
        ItemSnapshot {
            org_id,
            name: "a.png".into(),
            folder_id: None,
            content_type: "image/png".into(),
            size: 12,
            sha256: "ab".into(),
            width: Some(4),
            height: None,
            alt: String::new(),
            title: "T".into(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: true,
            visibility: "private".into(),
            version_id,
            trashed_at: None,
            tags: None,
            alts: None,
        }
    }

    fn item_json(org_id: Option<Uuid>, version_id: Uuid) -> Value {
        json!({
            "org_id": org_id, "name": "a.png", "folder_id": null, "content_type": "image/png",
            "size": 12, "sha256": "ab", "width": 4, "height": null, "alt": "", "title": "T",
            "caption": "", "decorative": false, "alt_ai_assisted": true, "visibility": "private",
            "version_id": version_id, "trashed_at": null,
        })
    }

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let (unit, version) = (Uuid::now_v7(), Uuid::now_v7());
        let uploaded = ItemUploaded(Change::created(ItemSnapshot {
            tags: Some(vec!["x".into()]),
            ..item(Some(unit), version)
        }));
        let mut tagged = item_json(Some(unit), version);
        tagged["tags"] = json!(["x"]);
        assert_eq!(serde_json::to_value(&uploaded).unwrap(), json!({"after": tagged}));

        let alts = BTreeMap::from([("vi".to_owned(), "Ảnh".to_owned())]);
        let updated = ItemUpdated(Change::updated(
            ItemSnapshot { alts: Some(BTreeMap::new()), ..item(None, version) },
            ItemSnapshot { alts: Some(alts), ..item(None, version) },
        ));
        let (mut before, mut after) = (item_json(None, version), item_json(None, version));
        before["alts"] = json!({});
        after["alts"] = json!({"vi": "Ảnh"});
        assert_eq!(
            serde_json::to_value(&updated).unwrap(),
            json!({"before": before, "after": after})
        );

        let purged = ItemPurged(Change::deleted(item(None, version)));
        assert_eq!(
            serde_json::to_value(&purged).unwrap(),
            json!({"before": item_json(None, version)})
        );

        let moved = FolderUpdated(Change::updated(
            FolderSnapshot { name: "A".into(), parent_id: None },
            FolderSnapshot { name: "A".into(), parent_id: Some(unit) },
        ));
        assert_eq!(
            serde_json::to_value(&moved).unwrap(),
            json!({"before": {"name": "A", "parent_id": null}, "after": {"name": "A", "parent_id": unit}})
        );

        let renamed = TagUpdated(Change::updated(
            TagSnapshot { name: "a".into(), items: None },
            TagSnapshot { name: "b".into(), items: None },
        ));
        assert_eq!(
            serde_json::to_value(&renamed).unwrap(),
            json!({"before": {"name": "a"}, "after": {"name": "b"}})
        );
        let deleted = TagDeleted(Change::deleted(TagSnapshot { name: "a".into(), items: Some(3) }));
        assert_eq!(
            serde_json::to_value(&deleted).unwrap(),
            json!({"before": {"name": "a", "items": 3}})
        );
    }
}
