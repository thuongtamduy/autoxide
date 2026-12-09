//! Table `bookmarks_bookmark`. Every table of the module `bookmarks` is named `bookmarks_…`.
//!
//! Written with the schema builder, not SQL: the same migration runs on SQLite and PostgreSQL. `up` and `down`
//! only record steps in a `Plan`; the kernel runs them in one transaction.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

/// Helper tables the kernel defines and this module owns: `bookmarks_events` (the transactional outbox behind
/// `Outbox::record`) and `bookmarks_jobs` (the job queue).
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_bookmark"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("bookmarks_bookmark")
                .column(schema::pk_uuid("id"))
                // A tenant-level table: `tenant_id`, NOT NULL, no default.
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("owner_id"))
                .column(schema::string_len("url", 2000))
                .column(schema::string_len("title", 200))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // A user keeps a link once: the database refuses the second one, also when two requests
        // arrive together. Every key and index of a tenant-level table starts with `tenant_id`.
        plan.create_index(
            Index::unique("bookmarks_bookmark_owner_url_unique")
                .on("bookmarks_bookmark", ["tenant_id", "owner_id", "url"]),
        );
        // The list of one user, paged by id.
        plan.create_index(
            Index::new("bookmarks_bookmark_owner_idx")
                .on("bookmarks_bookmark", ["tenant_id", "owner_id", "id"]),
        );
        // The retention job sweeps the whole database by age. An index that does not start with
        // `tenant_id` says so in its name: `…_sweep_idx`.
        plan.create_index(
            Index::new("bookmarks_bookmark_created_sweep_idx")
                .on("bookmarks_bookmark", ["created_at"]),
        );
        helper_tables(plan, "bookmarks", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "bookmarks", HELPERS);
        plan.drop_table("bookmarks_bookmark");
    }
}
