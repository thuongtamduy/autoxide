//! `org_id` becomes NOT NULL (every note belongs to a unit; the comment of the record always said so), and the list
//! gets the indexes its queries need.
//!
//! Every list query is `tenant_id = ? [AND scope] AND deleted_at IS NULL ORDER BY <sort>, id LIMIT n`. An index
//! serves it without sorting only when it starts with the equality columns and continues with the sort columns, in
//! the order of the query: so the whole-tenant scope (administrators) needs `(tenant_id, <sort>, id)` and the
//! "own notes" scope `(tenant_id, owner_id, <sort>, id)`. Without them the database reads every note of the scope
//! and sorts it: the time grows with the size of the table (measured: 7 ms at 10 000 notes, 40 ms at 113 000).
//!
//! The trash is read the same way (`deleted_at IS NOT NULL ORDER BY id`) and was indexed by `(tenant_id, id,
//! deleted_at)`, whose last column served nothing: a trash list filters by scope and sorts by `id`.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Indexes of the live notes, each `(tenant_id, [owner_id,] <sort>, id)`; the sort `created` is `id` itself (UUIDv7).
const LIVE_INDEXES: &[(&str, &[&str])] = &[
    ("notes_note_live_idx", &["tenant_id", "id"]),
    ("notes_note_title_idx", &["tenant_id", "title", "id"]),
    ("notes_note_updated_idx", &["tenant_id", "updated_at", "id"]),
    ("notes_note_owner_updated_idx", &["tenant_id", "owner_id", "updated_at", "id"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_org_required_and_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index("notes_note_trash_idx", "notes_note");
        // The root unit has the id of the tenant: a note without a unit belongs to the root.
        plan.sql("UPDATE notes_note SET org_id = tenant_id WHERE org_id IS NULL");
        match plan.backend() {
            DatabaseBackend::Sqlite => rebuild(plan, true),
            _ => {
                plan.sql_for(
                    DatabaseBackend::Postgres,
                    "ALTER TABLE notes_note ALTER COLUMN org_id SET NOT NULL",
                );
            }
        }
        for (name, columns) in LIVE_INDEXES {
            plan.create_index(Index::new(*name).on("notes_note", *columns).live_only());
        }
        // The trash list: by scope, newest first. The trash is small (the daily purge empties it after the retention
        // period), so one index for the whole tenant is enough, and the purge job's scan by `deleted_at` reads it too.
        plan.create_index(
            Index::new("notes_note_trash_idx").on("notes_note", ["tenant_id", "id"]).trashed_only(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("notes_note_trash_idx", "notes_note");
        for (name, _) in LIVE_INDEXES {
            plan.drop_index(*name, "notes_note");
        }
        match plan.backend() {
            DatabaseBackend::Sqlite => rebuild(plan, false),
            _ => {
                plan.sql_for(
                    DatabaseBackend::Postgres,
                    "ALTER TABLE notes_note ALTER COLUMN org_id DROP NOT NULL",
                );
            }
        }
        plan.create_index(
            Index::new("notes_note_trash_idx")
                .on("notes_note", ["tenant_id", "id", "deleted_at"])
                .trashed_only(),
        );
    }
}

/// SQLite cannot change the nullability of a column: create the table in its new shape (`org_id` NOT NULL when
/// `org_required`, else NULL as in `m0001`), copy the rows, drop the old table (with its indexes), rename, and create
/// again the indexes `m0001` made.
fn rebuild(plan: &mut Plan, org_required: bool) {
    plan.create_table(
        Table::new("notes_note_new")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("owner_id"))
            .column(schema::string_len("title", 200))
            .column(schema::text("body"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(if org_required { schema::uuid("org_id") } else { schema::uuid_null("org_id") })
            .soft_delete(),
    );
    plan.sql(
        "INSERT INTO notes_note_new (tenant_id, id, owner_id, title, body, created_at, updated_at, org_id, \
         deleted_at, deleted_by) SELECT tenant_id, id, owner_id, title, body, created_at, updated_at, org_id, \
         deleted_at, deleted_by FROM notes_note",
    );
    plan.drop_table("notes_note");
    plan.rename_table("notes_note_new", "notes_note");
    plan.create_index(
        Index::new("notes_note_org_idx")
            .on("notes_note", ["tenant_id", "org_id", "id"])
            .live_only(),
    );
    plan.create_index(
        Index::new("notes_note_owner_idx")
            .on("notes_note", ["tenant_id", "owner_id", "id"])
            .live_only(),
    );
    plan.create_index(
        Index::unique("notes_note_owner_title_unique")
            .on("notes_note", ["tenant_id", "owner_id", "title"])
            .live_only(),
    );
}
