//! The current content of a record, as its module hands it to a scanner.

use uuid::Uuid;

use crate::secret::sha256;
use crate::tenancy::OrgId;

/// What the caller of [`ContentSource::load`](super::ContentSource::load) will use, so that the rest is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Want {
    /// Texts only.
    Texts,
    /// Texts, and the ids of the pictures.
    TextsAndPictures,
}

/// A record as it is saved now: only fields the module declares ([`ContentField`](super::ContentField)).
///
/// **It holds what people wrote.** Do not log it, put it in an event or keep a copy: read it again when it is needed,
/// so that what is deleted is gone everywhere.
// `Debug` viết tay: `{:?}` trong một dòng log không được mang chữ người dùng gõ ra ngoài.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentRecord {
    pub id: Uuid,
    /// The unit of the organization tree it belongs to; the tenant's root for what every unit shares.
    pub org_id: Uuid,
    /// The person it belongs to, for a kind that is [`owned`](super::ContentKind::owned).
    pub owner_id: Option<Uuid>,
    /// What people call it, plain text: its name or title. Shown to people who may read the record; not scanned and
    /// never sent outside, so give the same words as a text too when they are to be read.
    pub title: String,
    /// Everybody can see it now: published, on sale. Only a public record may leave the server
    /// ([`Contents::outside_part`](super::Contents::outside_part)). An event of
    /// [`ContentKind::changed_by`](super::ContentKind::changed_by) follows each change of it.
    pub public: bool,
    pub texts: Vec<ContentText>,
    /// Filled when asked for ([`Want::TextsAndPictures`]).
    pub pictures: Vec<ContentPicture>,
    /// How the kernel loaded it; `None` for one a module built.
    pub(super) want: Option<Want>,
    /// The stamp of the whole record, kept by the part of it that may leave the server.
    pub(super) whole: Option<String>,
}

impl ContentRecord {
    /// A saved record. `public`: everybody can see it now.
    pub fn new(id: Uuid, org_id: Uuid, title: impl Into<String>, public: bool) -> Self {
        ContentRecord {
            id,
            org_id,
            owner_id: None,
            title: title.into(),
            public,
            texts: Vec::new(),
            pictures: Vec::new(),
            want: None,
            whole: None,
        }
    }

    /// Something a person is typing and asks about before it is saved ([`ContentChecker`](super::ContentChecker)): it
    /// has no id yet. It counts as public: its fields declared `outside` may leave the server, because the person asked.
    pub fn draft(org_id: OrgId) -> Self {
        Self::new(Uuid::nil(), org_id.as_uuid(), "", true)
    }

    /// The person it belongs to (`None`: nobody).
    #[must_use]
    pub fn owned_by(mut self, owner_id: Option<Uuid>) -> Self {
        self.owner_id = owner_id;
        self
    }

    /// Adds the text of the field `field` in the language `locale` (`None`: it has none). Plain text: take markup out
    /// first. An empty one is dropped. Several texts may share a field and a language (the labels of a menu): give each
    /// on its own.
    pub fn text(&mut self, field: &'static str, locale: Option<&str>, text: impl Into<String>) {
        let text = text.into();
        if !text.trim().is_empty() {
            let locale = locale.map(str::to_owned);
            self.texts.push(ContentText { field, locale, text, public: true });
        }
    }

    /// Adds a picture: a file of the module `files` attached to this record under `<kind>:<id>`, the only way a scanner
    /// can open it.
    pub fn picture(&mut self, field: &'static str, file_id: Uuid) {
        self.pictures.push(ContentPicture { field, file_id, held_by: None, public: true });
    }

    /// Like [`picture`](Self::picture), for a file attached under another kind, `<held_by>:<id>` with the same id.
    pub fn picture_held_by(&mut self, field: &'static str, file_id: Uuid, held_by: &'static str) {
        let held_by = Some(held_by);
        self.pictures.push(ContentPicture { field, file_id, held_by, public: true });
    }

    /// A fingerprint of the texts, the pictures and whether the record is public, for [`Contents::conclude`](super::Contents::conclude) to tell whether
    /// the record is still what the scanner read. The part that may leave the server has the stamp of the whole record.
    /// It can be stored with queued work, with the care due to personal data: a short text can be guessed from it.
    pub fn stamp(&self) -> String {
        if let Some(whole) = &self.whole {
            return whole.clone();
        }
        let texts = self.texts.iter().map(|text| {
            serde_json::json!(["text", text.field, text.locale, text.public, text.text]).to_string()
        });
        let pictures = self.pictures.iter().map(|picture| {
            let ContentPicture { field, file_id, held_by, public } = picture;
            serde_json::json!(["picture", field, file_id, held_by, public]).to_string()
        });
        // Băm từng phần rồi băm danh sách đã sắp: module trả các đoạn theo thứ tự nào cũng ra cùng một dấu.
        let mut parts: Vec<String> = texts.chain(pictures).map(|part| sha256(&part)).collect();
        parts.sort_unstable();
        // Trạng thái công khai quyết định thứ được gửi ra ngoài, nên kết luận về bản nháp không còn đúng khi bài đã đăng.
        parts.push(self.public.to_string());
        format!("{}{}", self.want.map_or(DRAFT, want_prefix), sha256(&parts.join(" ")))
    }
}

// Đầu của dấu nói bản ghi đã nạp thế nào, để lúc so nạp lại đúng như thế. Bản nháp không so được với gì.
const DRAFT: &str = "d-";

const fn want_prefix(want: Want) -> &'static str {
    match want {
        Want::Texts => "t-",
        Want::TextsAndPictures => "p-",
    }
}

/// How the record behind `stamp` was loaded; `None`: it is not the stamp of a saved record.
pub(super) fn want_of(stamp: &str) -> Option<Want> {
    [Want::Texts, Want::TextsAndPictures]
        .into_iter()
        .find(|want| stamp.starts_with(want_prefix(*want)))
}

impl std::fmt::Debug for ContentRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContentRecord")
            .field("id", &self.id)
            .field("texts", &self.texts.len())
            .field("pictures", &self.pictures.len())
            .finish_non_exhaustive()
    }
}

/// A text of a record.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentText {
    /// The name of the declared field.
    pub field: &'static str,
    pub locale: Option<String>,
    pub text: String,
    /// `false`: not everybody sees it, although the record is public (an edit of a published post that is not published
    /// yet), so it never leaves the server. `true` unless the module sets it after adding the text.
    pub public: bool,
}

impl std::fmt::Debug for ContentText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContentText")
            .field("field", &self.field)
            .field("locale", &self.locale)
            .finish_non_exhaustive()
    }
}

/// A picture of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentPicture {
    /// The name of the declared field.
    pub field: &'static str,
    pub file_id: Uuid,
    /// The kind of record the file is attached to, when it is not the kind of the record itself.
    pub held_by: Option<&'static str>,
    /// As [`ContentText::public`].
    pub public: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(texts: &[(&'static str, &str)], want: Want) -> ContentRecord {
        let mut record = ContentRecord::new(Uuid::from_u128(1), Uuid::from_u128(2), "x", true);
        for (field, text) in texts {
            record.text(field, Some("vi"), *text);
        }
        record.want = Some(want);
        record
    }

    #[test]
    fn dau_theo_noi_dung_khong_theo_thu_tu() {
        let first = record(&[("name", "a"), ("note", "b"), ("note", " ")], Want::Texts);
        let same = record(&[("note", "b"), ("name", "a")], Want::Texts);
        assert_eq!(first.stamp(), same.stamp());
        assert_eq!(want_of(&first.stamp()), Some(Want::Texts));
        // Đổi chữ, đổi trường, thêm ảnh, đổi thứ công khai: dấu khác.
        assert_ne!(first.stamp(), record(&[("name", "a"), ("note", "c")], Want::Texts).stamp());
        assert_ne!(first.stamp(), record(&[("name", "b"), ("note", "a")], Want::Texts).stamp());
        let mut hidden = same.clone();
        hidden.texts[0].public = false;
        assert_ne!(first.stamp(), hidden.stamp());
        let mut unpublished = same.clone();
        unpublished.public = false;
        assert_ne!(first.stamp(), unpublished.stamp());
        let mut picture = record(&[], Want::TextsAndPictures);
        let without = picture.stamp();
        picture.picture("image", Uuid::from_u128(3));
        assert_ne!(without, picture.stamp());
        assert_eq!(want_of(&picture.stamp()), Some(Want::TextsAndPictures));
        // Bản nháp không phải bản ghi đã lưu.
        assert_eq!(want_of(&ContentRecord::draft(OrgId::from_uuid(Uuid::nil())).stamp()), None);
    }

    #[test]
    fn in_go_loi_khong_mang_chu_nguoi_dung() {
        let record = record(&[("note", "bí mật của tôi")], Want::Texts);
        assert!(!format!("{record:?} {:?}", record.texts).contains("bí mật"));
    }
}
