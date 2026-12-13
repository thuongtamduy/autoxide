//! Contract of the `files` module:
//!
//! - the shared trait `autoxide_kernel::unstable::storage::Storage` (where files are stored); other modules get it with
//!   `context.require::<dyn Storage>()` (registered AFTER `files`);
//! - the [`Files`] trait: reads a file a user uploaded through `/api/v1/files`, under exactly the viewing
//!   rule of `files` (the file owner or `files.manage`). Other modules use it to receive a file a user
//!   uploaded (e.g. `catalog` copies the file of a digital good into its own place) without reading the
//!   `files_file` table;
//! - the [`Scanner`] trait: a virus scanner a module (often in another repository) plugs into `files`, e.g. a
//!   ClamAV or cloud-scanner connector. `files` uses it if present, see [`Scanner`].

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::ByteStream;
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
/// - The contract uses [`ByteStream`] from `autoxide_kernel::unstable::storage`, so the crate needs the kernel's
///   `unstable` feature; that type may change in a minor release.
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
