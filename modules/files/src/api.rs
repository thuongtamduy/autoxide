//! Contract of the `files` module:
//!
//! - the shared trait `autoxide_kernel::unstable::storage::Storage` (where files are stored); other modules get it with
//!   `context.require::<dyn Storage>()` (registered AFTER `files`);
//! - the [`Files`] trait: reads a file a user uploaded through `/api/v1/files`, under exactly the viewing
//!   rule of `files` (the file owner or `files.manage`). Other modules use it to receive a file a user
//!   uploaded (e.g. `catalog` copies the file of a digital good into its own place) without reading the
//!   `files_file` table. It also gives the public addresses of files made public, which needs no permission on them
//!   ([`Files::public_urls`]);
//! - the [`Attachments`] trait: links a file to a record of another module ([`RecordKey`], e.g.
//!   `orders.order:0190…`), lists and opens the files of one record. The owning module checks the caller's access to
//!   its record; `files` never grants access from a record key alone;
//! - the [`Scanner`] trait: a virus scanner a module (often in another repository) plugs into `files`, e.g. a
//!   ClamAV or cloud-scanner connector. `files` uses it if present, see [`Scanner`].
//!
//! Everything in this module, and `autoxide_files::module`, is a stable Rust contract under SemVer, unlike the `api` of
//! other module crates (see `docs/COMPATIBILITY.md`). The `Storage` trait above is not: it belongs to the kernel's
//! unstable tier.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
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

    /// The public addresses of those of the files `ids` that tenant `tenant` serves publicly now: made public with
    /// `PUT /api/v1/files/{id}/public`, not in the trash, cleared by the virus scan. Any other id (missing, of another
    /// tenant, not public, …) is simply absent from the answer, with no reason given.
    ///
    /// Needs no permission on the files, because the address is public: a module may call it for a reviewer who only
    /// holds that module's permissions, or from a public endpoint. One query for the whole batch; at most 200 different
    /// ids, more is a validation error on field `ids`.
    ///
    /// Anyone downloads the file at its address without signing in (`GET /api/v1/files/public/{token}`; add
    /// `?variant=<size>` for an image thumbnail). The address depends only on the tenant and the file id: it stays the
    /// same when the file is made public again, so a module may store it with its record (an article's cover image,
    /// a product photo). It is absolute when the server has a public URL (`AUTOXIDE_HTTP_PUBLIC_URL`), otherwise
    /// relative to the API (it starts with `/api/v1/`). The answer may lag a moment behind a change made just before;
    /// the public address itself always follows the latest state. The status of the tenant is not looked at: while
    /// a tenant is not served (suspended, in maintenance), its addresses answer `404`.
    async fn public_urls(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error>;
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
///   uploader with `files.upload`, or `files.manage`), so nobody can reach someone else's file by attaching it.
/// - The routes of `files` keep their own rule: `GET /api/v1/files?attached_to=…` lists only the files the caller
///   could see anyway. Knowing a record key never grants access to a file.
///
/// Lifecycle:
///
/// - A file moved to the trash disappears from [`list`](Self::list) / [`open`](Self::open) and comes back when
///   restored; a file deleted for good loses its links.
/// - When the record goes away — deleted by a person, or erased with its user's personal data — call
///   [`detach_record`](Self::detach_record) (the owning module's duty: otherwise its files stay attached). A
///   module that declares a [`ResourceChange::Removed`](autoxide_kernel::unstable::resource::ResourceChange)
///   lifecycle event for its kind gets this done by `files` when the event is delivered. The files stay with their
///   uploaders; a file whose uploader's account was deleted and that no record holds any more goes to the trash
///   (and cannot be restored: `files.file_unowned`).
/// - Do not attach files to a record of a deleted user (a key whose id is that user's id): `files` removes such links
///   while it erases the account, but cannot stop one made after.
/// - A file attached to a record is kept when its uploader's account is deleted: it belongs to the record's
///   owner. Its `owner_id` is cleared (the file no longer points to the deleted person). Links to any record whose
///   id is the deleted user's id (`auth.user:<id>`, `hr.employee:<id>`) are removed first: a file held only there is
///   personal data and is deleted. Keep an organization's documents about a person on a record with its own id.
#[autoxide_kernel::async_trait]
pub trait Attachments: Send + Sync {
    /// Attaches file `file_id` to `record`, if `principal` may view the file (see above). Attaching twice is not an
    /// error. Missing or not viewable: `files.file_not_found`.
    async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<FileInfo, Error>;

    /// Removes the link between `record` and file `file_id`; `principal` is recorded as who did it. Not linked: not
    /// an error.
    async fn detach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<(), Error>;

    /// Removes every link of `record` (the record was deleted); answers how many there were.
    async fn detach_record(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
    ) -> Result<u64, Error>;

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
