//! Contract of the `files` module:
//!
//! - the shared trait `autoxide_kernel::unstable::storage::Storage` (where files are stored); other modules get it with
//!   `context.require::<dyn Storage>()` (registered AFTER `files`);
//! - the [`Files`] trait: reads a file a user uploaded through `/api/v1/files`, under exactly the viewing
//!   rule of `files` (the file owner or `files.manage`). Other modules use it to receive a file a user
//!   uploaded (e.g. `catalog` copies the file of a digital good into its own place) without reading the
//!   `files_file` table. It also gives the public addresses of files made public, with the sizes an image
//!   comes in, which needs no permission on them ([`Files::public_files`]);
//! - the [`Attachments`] trait: links a file to a record of another module ([`RecordKey`], e.g.
//!   `orders.order:0190…`), lists and opens the files of one record. The owning module checks the caller's access to
//!   its record; `files` never grants access from a record key alone;
//! - [`RecordFiles`]: the owning module stores files it made itself on its records, stops the files on its records from being public (a deleted record, a takedown, a
//!   person's request), for good or until it shows them again; it also makes a file impossible to delete while a record needs
//!   it, and holds copies of files as evidence;
//! - the [`Scanner`] trait: a virus scanner a module (often in another repository) plugs into `files`, e.g. a
//!   ClamAV or cloud-scanner connector. `files` uses it if present, see [`Scanner`].
//!
//! Everything in this module, and `autoxide_files::module`, is a stable Rust contract under SemVer, unlike the `api` of
//! other module crates (see `docs/COMPATIBILITY.md`). The `Storage` trait above is not: it belongs to the kernel's
//! unstable tier.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::module::Later;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Information about an uploaded file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileInfo {
    pub id: Uuid,
    /// Display name (validated: no `/`, `\`, or control characters).
    pub name: String,
    pub content_type: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 of the content, lowercase hex.
    pub sha256: String,
    pub created_at: Timestamp,
}

impl FileInfo {
    /// Builds file information (for fakes in other modules' tests).
    pub fn new(
        id: Uuid,
        name: impl Into<String>,
        content_type: impl Into<String>,
        size: u64,
        sha256: impl Into<String>,
        created_at: Timestamp,
    ) -> Self {
        FileInfo {
            id,
            name: name.into(),
            content_type: content_type.into(),
            size,
            sha256: sha256.into(),
            created_at,
        }
    }
}

/// An opened file: information and content.
#[non_exhaustive]
pub struct OpenedFile {
    pub info: FileInfo,
    pub content: ByteStream,
}

impl OpenedFile {
    /// An opened file (for fakes in other modules' tests).
    pub fn new(info: FileInfo, content: ByteStream) -> Self {
        OpenedFile { info, content }
    }
}

/// Files a user has uploaded. The `files` module publishes `dyn Files`.
#[autoxide_kernel::async_trait]
pub trait Files: Send + Sync {
    /// Information about file `id` of tenant `tenant`, if `principal` may view it (the file owner who still has
    /// `files.upload`, or someone with `files.manage`). Missing or not viewable: `files.file_not_found`
    /// (does not reveal whether another person's file exists).
    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileInfo, Error>;

    /// Like [`find`](Self::find), with the content to read (copy, process). When uploads are scanned for viruses,
    /// a file not yet cleared answers `files.scan_pending`, `files.infected` or `files.scan_failed`.
    async fn open(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<OpenedFile, Error>;

    /// Like [`open`](Self::open), for content that leaves the system (an e-mail attachment, a file handed to a partner): an
    /// image comes **without its metadata**, which may tell where it was taken, as from a public address; its pixels,
    /// rotation and colour profile stay. Any other file comes as uploaded. `size` and `sha256` of the answer are those of
    /// the content given.
    ///
    /// `files.location_not_removable`: an image its metadata cannot be removed from (camera raw, Photoshop, damaged); it
    /// stays so, trying again is no use. Never give the original of [`open`](Self::open) instead.
    async fn open_cleaned(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<OpenedFile, Error>;

    /// Size in bytes of what [`open_cleaned`](Self::open_cleaned) gives, to tell before it is needed whether a file can go
    /// out: the same rule of who may view it and the same `files.location_not_removable`. It does not look at the virus
    /// scan, so a file still being scanned has an answer. The first call for an image reads through it: do not call it
    /// while holding a write transaction.
    async fn cleaned_size(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<u64, Error>;

    /// Those of the files `ids` that tenant `tenant` serves publicly now, with their public addresses: made public with
    /// `PUT /api/v1/files/{id}/public`, not in the trash, not hidden with a record, cleared by the virus scan. Any other
    /// id (missing, of another tenant, not public, …) is simply absent from the answer, with no reason given.
    ///
    /// An image also tells its width and height and the thumbnails it has, enough to write a `srcset`: see
    /// [`PublicFile`]. Any other type of file has its address only.
    ///
    /// Needs no permission on the files, because the address is public: a module may call it for a reviewer who only
    /// holds that module's permissions, or from a public endpoint. At most two queries for the whole batch, whatever its
    /// size; at most 200 different ids, more is a validation error on field `ids`.
    ///
    /// Anyone downloads the file, and its thumbnails, without signing in (`GET /api/v1/files/public/{token}`). An image is
    /// served without its metadata, which may tell where it was taken; one made public before the server did so, of a type
    /// it cannot be removed from, answers `404` there although it is listed here. The
    /// address of a file depends only on the tenant and the file id: it stays the same when the file is made public
    /// again. Still ask again when you answer instead of storing it with the record: it changes with the server's public
    /// URL. Do not store the thumbnails either: they are made in the background, moments after the upload. Addresses
    /// are absolute when the server has a public URL (`AUTOXIDE_HTTP_PUBLIC_URL`), otherwise relative to the API (they
    /// start with `/api/v1/`). The answer may lag a moment behind a change made just before; the public addresses
    /// themselves always follow the latest state. The status of the tenant is not looked at: while a tenant is not
    /// served (suspended, in maintenance), its addresses answer `404`.
    async fn public_files(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, PublicFile>, Error>;

    /// Those of the files `ids` that are public **at this moment**, by the same rule as [`public_files`](Self::public_files)
    /// but read from what was committed last, never from a copy that may lag: for an answer that decides something, a write
    /// or data sent out of the system (hand a picture to a partner only while its owner publishes it). To show addresses, use
    /// `public_files`, which spares the main database.
    ///
    /// Needs no permission on the files. One query; at most 200 different ids. The owner may still end the publication right
    /// after the answer: ask last, just before acting, and do not keep the answer.
    async fn public_now(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, Error>;
}

/// A file anyone may download, from [`Files::public_files`].
///
/// ```
/// use autoxide_files::api::PublicFile;
///
/// /// `srcset` of an image; `None` when only its `src` can be given.
/// fn srcset(image: &PublicFile) -> Option<String> {
///     let original = Some(format!("{} {}w", image.url, image.width?));
///     let smaller = image.thumbnails.iter().map(|one| format!("{} {}w", one.url, one.width));
///     Some(smaller.chain(original).collect::<Vec<_>>().join(", "))
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicFile {
    /// The public address of the file itself.
    pub url: String,
    /// Width of the image in pixels, as shown (after the rotation its EXIF data asks for). `None`, always together with
    /// `height`: not an image, or not known: not processed yet, stored before the server kept it, unreadable, a type
    /// that gets no thumbnails, larger than 64 MiB, or thumbnails are turned off.
    pub width: Option<u32>,
    /// Height of the image in pixels, as shown. See `width`.
    pub height: Option<u32>,
    /// The thumbnails that exist now, narrowest first, all smaller than the image. Empty for a small or animated image,
    /// when the storage quota was full, and for a file that is not an image.
    pub thumbnails: Vec<PublicThumbnail>,
}

impl PublicFile {
    /// A public file with its address only (for fakes in other modules' tests).
    pub fn new(url: impl Into<String>) -> Self {
        PublicFile { url: url.into(), width: None, height: None, thumbnails: Vec::new() }
    }

    /// Sets the width and height of the image.
    #[must_use]
    pub fn with_dimensions(mut self, width: u32, height: u32) -> Self {
        (self.width, self.height) = (Some(width), Some(height));
        self
    }

    /// Sets the thumbnails, in any order: they are kept narrowest first.
    #[must_use]
    pub fn with_thumbnails(mut self, mut thumbnails: Vec<PublicThumbnail>) -> Self {
        // Ảnh rất hẹp: hai cỡ có thể cùng chiều rộng sau khi làm tròn, xếp tiếp theo chiều cao.
        thumbnails.sort_by_key(|one| (one.width, one.height));
        self.thumbnails = thumbnails;
        self
    }
}

/// A smaller version of a public image, see [`PublicFile::thumbnails`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicThumbnail {
    /// Its public address: opens and closes together with the image's own.
    pub url: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl PublicThumbnail {
    /// A thumbnail (for fakes in other modules' tests).
    pub fn new(url: impl Into<String>, width: u32, height: u32) -> Self {
        PublicThumbnail { url: url.into(), width, height }
    }
}

/// Longest record key, in characters.
const RECORD_KEY_MAX: usize = 200;
/// Longest record id, in characters.
const RECORD_ID_MAX: usize = 128;

/// The key of a record of another module, `<module>.<kind>:<id>` — the same kind names as the object registry
/// (`auth.user`, `organizations.unit`, `notes.note`).
///
/// - `<module>` and `<kind>`: a lowercase letter, then lowercase letters, digits or `_`.
/// - `<id>`: 1 to 128 characters among ASCII letters, digits, `-`, `_` and `.` (a UUID, a number, a slug). A UUID is
///   stored in one form, lowercase with hyphens, so every spelling of it names the same record; so is any id of 32
///   hex digits, which reads as a UUID ([`id`](Self::id) then returns the hyphenated form).
/// - The whole key, after that, is at most 200 characters.
///
/// ```
/// use autoxide_files::api::RecordKey;
///
/// let key = RecordKey::new("orders.order", "0190a5b2-0000-7000-8000-000000000001").unwrap();
/// assert_eq!(key.as_str(), "orders.order:0190a5b2-0000-7000-8000-000000000001");
/// assert_eq!(RecordKey::parse(key.as_str()).unwrap(), key);
/// assert!(RecordKey::parse("orders:1").is_err());
/// assert_eq!(RecordKey::parse("orders.order:0190A5B2000070008000000000000001").unwrap(), key);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordKey {
    key: String,
    /// Where `:` is in `key`.
    split: usize,
}

impl RecordKey {
    /// Key of record `id` of kind `kind` (`<module>.<kind>`). Invalid: a validation error on field `record`.
    pub fn new(kind: &str, id: impl std::fmt::Display) -> Result<Self, Error> {
        Self::parse(&format!("{kind}:{id}"))
    }

    /// Reads `<module>.<kind>:<id>`. Invalid: a validation error on field `record`.
    pub fn parse(key: &str) -> Result<Self, Error> {
        Self::check(key).ok_or_else(|| {
            Error::validation(vec![
                FieldError::new(
                    "record",
                    "invalid",
                    "must be a record key `<module>.<kind>:<id>`, e.g. `orders.order:0190a5b2-…`: lowercase \
                     names, an id of 1 to {id_max} letters, digits, `-`, `_` or `.`",
                )
                .with_param("id_max", RECORD_ID_MAX),
            ])
        })
    }

    fn check(key: &str) -> Option<Self> {
        let (kind, id) = key.split_once(':')?;
        let (module, name) = kind.split_once('.')?;
        let name_ok = |part: &str| {
            part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        let id_ok = (1..=RECORD_ID_MAX).contains(&id.len())
            && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !(name_ok(module) && name_ok(name) && id_ok) {
            return None;
        }
        // Một UUID chỉ có một cách viết trong khoá (chữ thường, có gạch nối): cùng bản ghi luôn cùng khoá, dù module
        // gọi viết hoa hay viết liền.
        let id = match Uuid::try_parse(id) {
            Ok(uuid) => uuid.hyphenated().to_string(),
            Err(_) => id.to_owned(),
        };
        // Độ dài kiểm SAU khi chuẩn hoá (UUID viết liền dài thêm 4 ký tự): cột `record` là `varchar(200)`, Postgres từ
        // chối chuỗi dài hơn còn SQLite thì nhận — kiểm ở đây để hai database cùng một kết quả.
        let key = format!("{kind}:{id}");
        (key.len() <= RECORD_KEY_MAX).then_some(RecordKey { key, split: kind.len() })
    }

    /// The whole key, `<module>.<kind>:<id>`.
    pub fn as_str(&self) -> &str {
        &self.key
    }

    /// The kind, `<module>.<kind>`.
    pub fn kind(&self) -> &str {
        &self.key[..self.split]
    }

    /// The record id.
    pub fn id(&self) -> &str {
        &self.key[self.split + 1..]
    }
}

impl std::fmt::Display for RecordKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.key)
    }
}

/// Files attached to records of other modules. The `files` module publishes `dyn Attachments`; a module that
/// owns records (orders, cases…) uses it so its records carry files without each module inventing its own way.
///
/// Who may see what:
///
/// - **The owning module decides access to its record.** Before [`list`](Self::list) or [`open`](Self::open),
///   check that the caller may view the record; before [`attach`](Self::attach) or [`detach`](Self::detach), that
///   they may change it. `files` trusts that check: these calls read files of other uploaders.
/// - [`attach`](Self::attach) also requires that `principal` may view the file under the rule of `files` (its
///   uploader with `files.upload`, or `files.manage`), so nobody can reach someone else's file by attaching it. A file that
///   is public right now needs no such permission: anyone already downloads it. The record then only **borrows** it, below.
/// - The routes of `files` keep their own rule: `GET /api/v1/files?attached_to=…` lists only the files the caller
///   could see anyway. Knowing a record key never grants access to a file.
///
/// A borrowed file stays its uploader's:
///
/// - [`list`](Self::list) / [`open`](Self::open) give it while it is public: not once the uploader ends that, nor while a
///   record keeps it hidden. Public again: they give it again. `open` gives what anyone downloads: an image comes without
///   its metadata, and the size and SHA-256 in [`OpenedFile::info`] are those of that copy, not the ones `list` tells.
/// - The uploader may stop publishing or delete it at any time; [`RecordFiles::keep`] does not apply to it.
/// - The record counts as one that uses the file: while it is shown, the file is not closed because another record was
///   hidden or deleted. But hiding, withdrawing or detaching the borrowing record does not close the file
///   ([`Stopped::still_public`]); naming it in [`RecordFiles::hide`] does, for an order that covers the picture itself.
/// - Still public when its uploader's account is deleted, it is kept and belongs to the records that use it, borrowed no
///   more, though `open` still gives an image without its metadata: from then on it is hidden when all of them are. Not public by then, or also attached to a record of that person
///   (a portrait), it is deleted like their other files.
/// - A file someone else uploaded and attached, not borrowed, to a record of the deleted person counts as about them:
///   records that borrow it lose it, and it stops being public. Do not attach a shared picture, such as a default portrait,
///   to each person's record.
/// - Attached again by someone who may view it, it is borrowed no more.
///
/// Lifecycle:
///
/// - A file moved to the trash disappears from [`list`](Self::list) / [`open`](Self::open) and comes back when
///   restored; a file deleted for good loses its links.
/// - When the record is deleted for good, call [`RecordFiles::withdraw`] (the owning module's duty: otherwise its files stay attached, and public if they were). A
///   module that declares a [`ResourceChange::Removed`](autoxide_kernel::unstable::resource::ResourceChange)
///   lifecycle event for its kind gets this done by `files` when the event is delivered. The files stay with their
///   uploaders; a file whose uploader's account was deleted and that no record holds any more goes to the trash
///   (and cannot be restored: `files.file_unowned`).
/// - Do not attach files to a record of a deleted user (a key whose id is that user's id): `files` removes such links
///   while it erases the account, but cannot stop one made after.
/// - A file attached to a record is kept when its uploader's account is deleted: it belongs to the record's
///   owner. Its `owner_id` is cleared (the file no longer points to the deleted person). Links to any record whose
///   id is the deleted user's id (`auth.user:<id>`, `hr.employee:<id>`) are removed first: a file held only there is
///   personal data. It is deleted for good at once, content included and without waiting in the trash, whether the user
///   uploaded it or it has no owner (stored by a module with [`RecordFiles::store`], or its uploader's account is deleted
///   too). A file of another person stays that person's. Keep an organization's documents about a person on a record with its
///   own id. A record withdrawn before the account is deleted is no longer known to be about the user: its files follow the
///   rule for a withdrawn record.
#[autoxide_kernel::async_trait]
pub trait Attachments: Send + Sync {
    /// Attaches file `file_id` to `record`, if `principal` may view the file or the file is public now (see above).
    /// Attaching twice is not an error. Missing, or neither: `files.file_not_found`, or `permission_denied` for someone with
    /// no permission of `files`.
    async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<FileInfo, Error>;

    /// Removes the link between `record` and file `file_id`, as an ordinary edit of the record; `principal` is recorded
    /// as who did it. Not linked: not an error. A public file stays public: to stop that too, use
    /// [`RecordFiles::withdraw`].
    async fn detach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<(), Error>;

    /// One page of the files attached to `record` (not in the trash), by file id (`desc`: newest first).
    async fn list(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<FileInfo>, Error>;

    /// File `file_id` with its content, if it is attached to `record`. Not attached, in the trash or missing:
    /// `files.file_not_found`. Not yet cleared by the virus scanner: `files.scan_pending`, `files.infected` or
    /// `files.scan_failed`.
    async fn open(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error>;
}

/// Which files of a record a [`RecordFiles`] call is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Which<'a> {
    /// Every file attached to the record.
    All,
    /// Only these, among the files attached to the record.
    Only(&'a [Uuid]),
}

impl Which<'_> {
    pub(super) fn includes(&self, id: Uuid) -> bool {
        match self {
            Which::All => true,
            Which::Only(ids) => ids.contains(&id),
        }
    }
}

/// What [`RecordFiles::withdraw`] or [`RecordFiles::hide`] did. "Public" is: anyone downloads the file without signing
/// in, at its public address or with a share link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stopped {
    /// Files that were public until this call and no longer are. A repeated call finds nothing left to stop: empty.
    pub stopped: Vec<Uuid>,
    /// Files of the record left public because another record holds them, or because the record only borrowed them from
    /// their uploader ([`Attachments`]). To take one down all the same, name it in
    /// [`RecordFiles::hide`] ([`Which::Only`]), before withdrawing it. It stays public until its last record withdraws it:
    /// [`Attachments::detach`] does not end it. And if that last record only borrowed it, it stays public after that too,
    /// until its uploader or `files.manage` ends it: for a person's request to erase, do not rely on the other record,
    /// name the file in `hide`.
    pub still_public: Vec<Uuid>,
    /// Files named in [`Which::Only`] that are not attached to the record: nothing was done to them.
    pub not_attached: Vec<Uuid>,
}

/// What [`RecordFiles::show`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Shown {
    /// Files that are public again.
    pub reopened: Vec<Uuid>,
    /// Files still not public because another record keeps them hidden.
    pub still_hidden: Vec<Uuid>,
    /// Files named in [`Which::Only`] that are not attached to the record: nothing was done to them.
    pub not_attached: Vec<Uuid>,
}

/// What [`RecordFiles::keep`] did with each file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Kept {
    /// Files nobody can delete now, those kept before this call included.
    pub kept: Vec<Uuid>,
    /// Files NOT kept: the record only borrows them while they are public ([`Attachments`]), and their uploader may still
    /// delete them. Have someone who may view the file attach it, or keep a file of the module's own.
    pub borrowed: Vec<Uuid>,
    /// Files NOT kept: already in the trash. Restore them first.
    pub in_trash: Vec<Uuid>,
    /// Files named in [`Which::Only`] that are not attached to the record: nothing was done to them.
    pub not_attached: Vec<Uuid>,
}

/// What [`RecordFiles::hold_evidence`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Held {
    /// Files held as evidence now, until the date given.
    pub held: Vec<Uuid>,
    /// Files NOT held, among those named in [`Which::Only`] or, for [`Which::All`], attached to the record: not attached,
    /// deleted for good, or borrowed ([`Attachments`]) and no longer published by their uploader.
    pub not_held: Vec<Uuid>,
}

/// A copy of a file held as evidence, from [`RecordFiles::evidence`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Evidence {
    /// The file as it was when it was held; its `id` is the id of the file, which may be deleted since.
    pub file: FileInfo,
    pub held_at: Timestamp,
    /// When it is deleted; `None`: when the module releases it.
    pub until: Option<Timestamp>,
}

/// A file a module stores itself, for [`RecordFiles::store`]. `Debug` does not show the content.
#[derive(Clone)]
#[must_use = "it is stored by `RecordFiles::store`"]
pub struct NewFile {
    pub(super) key: String,
    pub(super) name: String,
    pub(super) content_type: String,
    pub(super) content: bytes::Bytes,
    pub(super) uploaded_by: Option<Uuid>,
    pub(super) expires_at: Option<Timestamp>,
}

impl NewFile {
    /// The file `name` of type `content_type` (a media type; the real one is read from the content and must agree) with
    /// `content`. `key` is the module's own name for it on the record, 1 to 100 visible ASCII characters: storing again with
    /// the same key gives the same file. Use what tells this file from others of the record: `pdf`, a version, the id of the
    /// job that makes it.
    pub fn new(
        key: impl Into<String>,
        name: impl Into<String>,
        content_type: impl Into<String>,
        content: impl Into<bytes::Bytes>,
    ) -> Self {
        NewFile {
            key: key.into(),
            name: name.into(),
            content_type: content_type.into(),
            content: content.into(),
            uploaded_by: None,
            expires_at: None,
        }
    }

    /// The file is user `user`'s as if they had uploaded it: it is in their files, they may rename and delete it, and it
    /// counts as their personal data. Once their account is deleted, the record keeps it. Without this it has no owner, and
    /// outside the module only `files.manage` sees it.
    ///
    /// The user of the request or job that makes the file, **never an id only typed by a caller**: `files` lists the owners of
    /// files among the people it holds data about, and what is held under an id is erased with that account. So
    /// [`RecordFiles::store`] refuses a user who has no account in the tenant and no access to it: `files.uploader_unknown`.
    pub fn uploaded_by(mut self, user: Uuid) -> Self {
        self.uploaded_by = Some(user);
        self
    }

    /// Deletes the file for good, content included, once `at` has passed (an hourly job does it), whoever holds it, unless a
    /// record [keeps](RecordFiles::keep) it by then: it is deleted when it is no longer kept. From `at` on it is not public any
    /// more; those who may open it otherwise still can until the job has run.
    pub fn delete_after(mut self, at: Timestamp) -> Self {
        self.expires_at = Some(at);
        self
    }
}

impl std::fmt::Debug for NewFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NewFile")
            .field("key", &self.key)
            .field("content_type", &self.content_type)
            .field("bytes", &self.content.len())
            .finish_non_exhaustive()
    }
}

/// What a module does with the files on ITS OWN records beyond attaching them. Four things: store files it made itself
/// (`store`), stop files from being public (`withdraw`, `hide`, `show`), keep them from being deleted (`keep`, `unkeep`), hold
/// copies as evidence (`hold_evidence`, `evidence`, `open_evidence`, `release_evidence`).
///
/// How a module stops the files on ITS OWN records from being public, for good ([`withdraw`](Self::withdraw)) or until
/// further notice ([`hide`](Self::hide), [`show`](Self::show)): the record was deleted, hidden after a complaint or an
/// authority's order, or a person asked for their data to be erased.
///
/// Build it once from the module's context and keep it in the service: [`new`](Self::new) in `Module::start`,
/// [`dormant`](Self::dormant) in `Module::dormant`.
///
/// ```no_run
/// # use autoxide_files::api::{RecordFiles, RecordKey, Which};
/// # use autoxide_kernel::{error::Error, event::Actor, module::StartContext, tenancy::TenantContext};
/// # async fn example(context: &mut StartContext<'_>, tenant: &TenantContext, id: uuid::Uuid) -> Result<(), Error> {
/// let files = RecordFiles::new(context); // in `start`
///
/// // An order to take the article down: its files stop being public, and come back with `show`.
/// let article = RecordKey::new("blog.article", id)?;
/// let result = files.hide(tenant, Actor::system(), &article, Which::All).await?;
/// // Another record uses these too. The order covers them as well: name them.
/// files.hide(tenant, Actor::system(), &article, Which::Only(&result.still_public)).await?;
/// # Ok(())
/// # }
/// ```
///
/// Rules:
///
/// - **Only the module's own records** (`<module>.…` of the module whose context built it; another record is an internal
///   error) and only files attached to them, in the tenant given. The caller needs no permission on the files, so **the
///   module checks first that the caller may do this to its record** (and to the record's organization unit).
/// - `actor` is who the audit log names: `Actor::from(&principal)`, or `Actor::system()` in a job or an event receiver.
/// - Each call is one transaction of its own; never call it inside a write transaction of the module. So the module's change
///   may commit and this call still fail (a crash, the database away). Make the change bring the call with it: queue a job
///   in the SAME transaction (`JobQueue::enqueue(&transaction, …)`), retried until it succeeds. To act without waiting for
///   the worker, also call it right after the commit.
/// - **That job carries the record's id, not the call to make.** Its handler reads the record as it is now and brings the
///   files in line: deleted for good, `withdraw`; hidden for any reason or in the trash, `hide`; otherwise `show`, then
///   read the record once more and `hide` if it was hidden meanwhile. A late or repeated job then never reopens a record
///   hidden since.
/// - A record has one hidden state per file, whatever the reasons: restoring a record from the trash must not `show` it
///   while a complaint still hides it. Its files may also be left alone while it is in the trash.
/// - For a deletion, a `Removed` event (`Manifest::resource_events`) does the same as `withdraw` with no job. Emit it when
///   the record is deleted for good, not when it goes to the trash.
/// - After `attach`, read the record again: if it was deleted or hidden meanwhile, `withdraw` or `hide`.
/// - It works while the tenant is read-only. The kernel refuses the request, job or event before the module's code runs,
///   so mark the route, tool, job or subscription `allowed_while_read_only()`, for what the law requires only; `show` is
///   ordinary work.
/// - **A file its uploader made public on their own, even before it was attached, is taken down too**: attaching it puts it
///   in the record's hands. The audit log says why (`files.file_unpublished` with `reason` `record` and the record).
///   Someone who still may (`files.share_permanent`) can make a withdrawn file public again at the same address; a hidden
///   file cannot be made public or shared by link (`409 files.file_withheld`).
/// - A record whose id is a user's own id (`hr.employee:<user id>`) is withdrawn by `files` when that account is deleted,
///   and evidence held for it is deleted, whatever [`keep`](Self::keep) or the date says: put what must be kept about a
///   person on a record with its own id. Do not do it again from an account-deletion handler: the events would name the
///   deleted user.
/// - While a file is hidden, attaching it to another record does not make it public, and removing the record that hides it
///   ends its publication for good, unless another hidden record that already held the file can still show it (and the
///   file was not hidden by name). Any holder counts as "another record" for [`Which::All`], a complaint the
///   file is attached to included, but not evidence ([`hold_evidence`](Self::hold_evidence)): read [`Stopped::still_public`].
/// - Events: `files.file_unpublished`, `files.file_hidden`, `files.file_shown`, besides `files.file_detached`.
///
/// How soon the file is out of reach:
///
/// - From this server at once, thumbnails included: `404`. Browsers ask again before showing their copy.
/// - A CDN in front may serve its copy for up to `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`, plus 5 minutes while it
///   revalidates. For a faster end purge it at the CDN: take the addresses, thumbnails included, from
///   [`Files::public_files`] before the call.
/// - Signed download addresses given to people who may see the file keep working until they expire
///   (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, 5 minutes by default).
/// - The uploader and `files.manage` still see the file. To delete its content, delete the file.
///
/// Keeping and holding:
///
/// | | [`keep`](Self::keep) | [`hold_evidence`](Self::hold_evidence) |
/// | --- | --- | --- |
/// | For | a file the record cannot do without: a sold download, an accounting document | proof of what was there: a reported picture, a published version |
/// | Its uploader deletes the file | refused, `409 files.file_kept` | works as usual; the copy stays |
/// | Who reads it then | whoever could before | this module only |
/// | Ends | `unkeep`, `detach`, `withdraw`, or the `Removed` event | the date, or `release_evidence` |
///
/// Both are for what the module must keep by law or by contract: hold no longer than that needs, and tell a person who asks
/// for the erasure of their data what is kept and why. Deleting the tenant deletes everything.
#[derive(Debug, Clone)]
pub struct RecordFiles {
    // Module mà context đã nêu tên: chỉ bản ghi của module này.
    pub(super) module: &'static str,
    // Điền khi mọi module đã khởi động; rỗng: chính `files` đang tắt.
    pub(super) files: Later<RunningFiles>,
}

// Phần đang chạy của `files`, `files` công bố cho `RecordFiles` dựng ở module khác. Kiểu riêng tư: ngoài crate không gọi tên
// được, nên không ai ghi event hay lấy chứng cứ của `files` bằng đường này.
pub(super) struct RunningFiles {
    pub(super) outbox: Outbox,
    pub(super) evidence: Arc<dyn EvidenceStore>,
    pub(super) module_files: Arc<dyn ModuleFiles>,
}

impl std::fmt::Debug for RunningFiles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RunningFiles")
    }
}

// Lưu file module tự làm ra (`stored.rs`), sau khi `RecordFiles` đã kiểm bản ghi thuộc module gọi.
#[autoxide_kernel::async_trait]
pub(super) trait ModuleFiles: Send + Sync {
    async fn store(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        file: NewFile,
    ) -> Result<FileInfo, Error>;
}

// Việc của `files` với chứng cứ (`evidence.rs`), sau khi `RecordFiles` đã kiểm bản ghi thuộc module gọi. Trait chứ không phải
// kiểu service: `api` không trỏ vào phần bên trong của crate.
#[autoxide_kernel::async_trait]
pub(super) trait EvidenceStore: Send + Sync {
    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        (record, files): (&RecordKey, Which<'_>),
        case: &RecordKey,
        until: Option<Timestamp>,
    ) -> Result<Held, Error>;

    async fn list(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<Evidence>, Error>;

    async fn open(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error>;

    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        case: &RecordKey,
        files: Which<'_>,
    ) -> Result<(), Error>;
}

/// A virus scanner that another module plugs into `files`.
///
/// The providing module declares `Manifest::provides::<dyn Scanner>()` and publishes it in `start` with
/// `context.provide::<dyn Scanner>(Arc::new(scanner))?`; the kernel starts it before `files` whatever the
/// registration order. Without a provider, `files` uses its built-in clamd connector when
/// `AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS` is set, and otherwise does not scan (`scan_status` `unscanned`). Setting
/// both is a startup error.
///
/// With a scanner, every new file starts `pending_scan` and cannot be downloaded; a background job reads its
/// content and calls [`scan`](Self::scan), at most `AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS` per call:
///
/// - [`ScanVerdict::Clean`]: the file becomes `clean` and downloadable;
/// - [`ScanVerdict::Infected`]: the file becomes `infected`, is quarantined (no download, share links revoked) and
///   the event `files.file_infected` is recorded;
/// - [`ScanError::Retry`] or a timeout: retried with backoff, up to 10 attempts, then `scan_failed`;
/// - [`ScanError::Refused`]: `scan_failed` at once.
///
/// A scan may run more than once for the same file (retries, rescans): keep it free of side effects.
///
/// Rules for an implementation:
///
/// - Read `content` as a stream, chunk by chunk, and pass it on: never collect it in memory (files go up to
///   `AUTOXIDE_FILES_MAX_BYTES`, several GiB).
/// - Never block the thread (no blocking I/O, no long computation outside `tokio::task::spawn_blocking`): the time
///   limits only stop code that awaits.
/// - Content arrives as [`ByteStream`] (`autoxide_kernel::stream`), part of the stable contract.
#[autoxide_kernel::async_trait]
pub trait Scanner: Send + Sync {
    /// Scans `content`, the whole file, read to the end.
    async fn scan(&self, content: ByteStream) -> Result<ScanVerdict, ScanError>;

    /// Checks that the scanner answers (`autoxide doctor`, at most 10 seconds).
    async fn ping(&self) -> Result<(), Error>;

    /// What and where the scanner is, for logs and `autoxide doctor` (e.g. `clamd at 127.0.0.1:3310`). No secrets.
    fn describe(&self) -> String;
}

/// The answer of a [`Scanner`] about one file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScanVerdict {
    /// No threat found.
    Clean,
    /// A threat found, with its name as the scanner reports it (kept up to 255 characters).
    Infected(String),
}

/// Why a [`Scanner`] gave no verdict.
#[derive(Debug)]
#[non_exhaustive]
pub enum ScanError {
    /// A temporary failure (network, scanner busy, storage): the scan is retried later.
    Retry(Error),
    /// The scanner refuses this file for good (e.g. larger than it accepts), with the reason: the file is marked
    /// `scan_failed` without retrying.
    Refused(String),
}
