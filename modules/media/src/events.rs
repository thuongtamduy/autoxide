//! Event module `media` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module:
//! module `audit` ghi "trước / sau" từ đó. Event ghi CÙNG transaction với thay đổi.

use autoxide_kernel::event::{Event, EventInfo};
use serde::Serialize;
use serde_json::Value;

/// Dữ liệu chung của mọi event của module.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

/// Một loại event: tên, mô tả, và kiểu dữ liệu `Change`.
macro_rules! events {
    ($(($kind:ident, $scope:ident, $name:literal, $description:literal)),* $(,)?) => {
        $(
            #[derive(Debug, Serialize)]
            #[serde(transparent)]
            pub(crate) struct $kind(pub Change);

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$(EventInfo::new($name, $description).$scope()),*]
        }
    };
}

events! {
    (ItemUploaded, about_unit, "media.item_uploaded", "A media item was uploaded."),
    (ItemUpdated, about_unit, "media.item_updated", "The details of a media item (name, texts, folder, visibility) changed."),
    (ItemContentReplaced, about_unit, "media.item_content_replaced", "The content of a media item was replaced; its id stayed."),
    (ItemTrashed, about_unit, "media.item_trashed", "A media item was moved to the trash."),
    (ItemRestored, about_unit, "media.item_restored", "A media item was restored from the trash."),
    (ItemPurged, about_unit, "media.item_purged", "A media item was deleted for good."),
    (FolderCreated, about_tenant, "media.folder_created", "A media folder was created."),
    (FolderUpdated, about_tenant, "media.folder_updated", "A media folder was renamed or moved."),
    (FolderDeleted, about_tenant, "media.folder_deleted", "An empty media folder was deleted."),
    (TagUpdated, about_tenant, "media.tag_updated", "A media tag was renamed."),
    (TagDeleted, about_tenant, "media.tag_deleted", "A media tag was deleted and removed from every item."),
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
                .activity("{actor} uploaded “{name}”", crate::permissions::MEDIA_READ)
                .streamable(crate::permissions::MEDIA_READ),
            "media.item_trashed" => event
                .activity("{actor} moved “{name}” to the trash", crate::permissions::MEDIA_READ),
            _ => event,
        })
        .collect()
}
