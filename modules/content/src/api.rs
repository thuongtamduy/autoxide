//! Contract of the `content` module for other modules.
//!
//! [`PublishedEntries`] (the published version of a post or page) and [`SiteExtensions`] (other modules'
//! parts of the website shell). Obtain them with `context.require::<dyn …>()` in `Module::start` (register
//! AFTER `content`). This file does not reference the module's internals.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Snapshot of the published version of a post / page (step 37 C1): enough for another module (e.g. the legal
/// documents of `compliance`) to copy it into an immutable version without reading `content`'s tables.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishedSnapshot {
    pub entry_id: Uuid,
    pub title: String,
    pub locale: String,
    /// The published ProseMirror JSON body.
    pub body: serde_json::Value,
    pub plain_text: String,
    /// Revision of the published version (not the draft).
    pub revision_id: Uuid,
    pub published_at: Timestamp,
}

/// Reads the published version of a post / page. Obtain it with `context.require::<dyn PublishedEntries>()`
/// (register AFTER `content`).
#[autoxide_kernel::async_trait]
pub trait PublishedEntries: Send + Sync {
    /// Published version of entry `entry_id`; not published or missing → `None`.
    async fn published_snapshot(
        &self,
        tenant: &TenantContext,
        entry_id: Uuid,
    ) -> Result<Option<PublishedSnapshot>, Error>;
}

/// Part of another module in the website shell (`GET /api/v1/content/public/site`, step 67): e.g. the
/// cookie consent settings and tracking codes of `compliance`. `content` registers before those modules so
/// it cannot `require` them; the later module plugs itself in through [`SiteExtensions`] (obtained with
/// `context.require::<dyn SiteExtensions>()` in `Module::start`). The result is in
/// `extensions.<module>` of the response, along with `ETag` and `max-age`. Returns public data only.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait SiteExtension: Send + Sync {
    /// The module's part for website `request.site` in language `request.locale`; `None`: nothing. Called
    /// when the website shell is recomputed (at most every 30 seconds per website), not on every request.
    async fn site(&self, request: &SiteRequest<'_>) -> Result<Option<serde_json::Value>, Error>;
}

/// The website shell being recomputed, passed to [`SiteExtension::site`].
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct SiteRequest<'a> {
    pub tenant: &'a TenantContext,
    /// The website's node of the organization tree (the root node for the website of the whole tenant): the
    /// module's part filters by it like a public endpoint.
    pub site: OrgId,
    /// The website's node and all its ancestors, nearest first (including the root): the data of these nodes
    /// shows on the website.
    pub lineage: &'a [OrgId],
    /// Language of the page, e.g. `vi`.
    pub locale: &'a str,
}

/// Registry of extensions to the website shell.
pub trait SiteExtensions: Send + Sync {
    /// Plugs `module`'s part (module name, once per module) into the website shell.
    fn register(
        &self,
        module: &'static str,
        extension: std::sync::Arc<dyn SiteExtension>,
    ) -> Result<(), Error>;
}
