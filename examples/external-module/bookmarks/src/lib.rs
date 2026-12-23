//! Module `bookmarks`: links a user keeps. An example of a module that lives outside the
//! Autoxide repository and still uses every part of the module contract: settings, migrations,
//! permissions, events, an event subscription, a scheduled job, REST routes in the OpenAPI
//! document, MCP tools and translations.
//!
//! A module crate shows two things to the outside, nothing else: `pub mod api` (what other
//! modules may use) and `pub fn module()` (for the binary). Everything else stays private, so
//! the compiler keeps other crates out of the tables and the service.

pub mod api;
mod config;
mod entity;
mod events;
mod http;
mod migration;
mod permissions;
mod retention;
mod service;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::tenancy::Relocation;

use crate::config::BookmarksConfig;
use crate::service::BookmarkService;

/// The `bookmarks` module, for a binary to register: `Autoxide::new().module(acme_bookmarks::module)`.
pub fn module() -> impl Module {
    BookmarksModule::default()
}

#[derive(Default)]
struct BookmarksModule {
    /// Set by `configure`, which the kernel calls before `start`.
    config: Option<BookmarksConfig>,
}

// The module contract: `manifest` declares everything known before the server starts (the kernel
// may build it more than once, so it stays cheap), `start` builds the service and registers what
// needs it (routes, MCP tools, the event subscription, the job, the trait for other modules).
/// The page that documents the module's error codes (`ERRORS.md`, one anchor per code).
const ERROR_DOCS: &str = "https://github.com/thuongtamduy/autoxide/blob/main/examples/external-module/bookmarks/ERRORS.md";

impl Module for BookmarksModule {
    fn manifest(&self) -> Manifest {
        // The name is the prefix of everything the module owns: tables (`bookmarks_…`), routes
        // (`/api/v1/bookmarks`), permissions, events, jobs, error codes and MCP tools (`bookmarks.…`).
        Manifest::new("bookmarks", "Bookmarks: links each user keeps, with a title.")
            // The modules this one cannot run without: here `auth`, whose "account deleted" event
            // it listens to. Turning `bookmarks` on (`AUTOXIDE_MODULES`) turns them on with it.
            .depends_on(["auth"])
            // `migration::all` is passed as a function, not called: the kernel calls it only when
            // it needs the migrations.
            .migrations(migration::all)
            .records([RecordInfo::of::<entity::Bookmark>()])
            // How each table travels when a tenant is split or merged; a run is blocked while one is left out. A
            // bookmark belongs to a person, not to a unit: it stays on a split and moves on a merge.
            .relocation(Relocation::new().stay(&["bookmarks_bookmark"]))
            .permissions(permissions::all())
            .events(events::all())
            // `include_str!` puts the file into the binary at compile time: nothing to ship next to it.
            .translation("vi", include_str!("../locales/vi.json"))
            // Where the module's error codes are documented: the `type` of a `bookmarks.…` problem
            // becomes `<this page>#<code>`, so agents and people can open the explanation. Point it at
            // your own page (one anchor per code).
            .error_docs(ERROR_DOCS)
            .schedules([retention::schedule()])
            // The reasons to reach every tenant's data, each named where it is used.
            .cross_tenant([retention::SWEEP])
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(BookmarksConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let retention_days = self.config.as_ref().map_or(0, |config| config.retention_days);
        // `context.kernel()?` hands out a handle of the kernel; the type the service expects
        // (`Outbox` here) tells the compiler which one.
        let service = Arc::new(BookmarkService::new(context.kernel()?));
        // An account was deleted (an event of the official `auth` module): delete its bookmarks.
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        context.job(JobRegistration::new(
            retention::CLEANUP,
            Arc::new(retention::Cleanup::new(retention_days)),
        ))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // Other modules see only the trait: `Arc<BookmarkService>` becomes `Arc<dyn Bookmarks>`.
        context.provide::<dyn api::Bookmarks>(service)
    }

    // Dormant mode: when an installer turns this module off (AUTOXIDE_MODULES), a deleted account's bookmarks
    // must still be deleted (personal data law). A module that holds personal data registers the same
    // handler here; this one does not export personal data, so it registers only the deletion.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.on_user_deleted(Arc::new(service::DormantBookmarks))
    }
}
