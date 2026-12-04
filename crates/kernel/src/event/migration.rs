//! Migration that creates the event table of a module.

use crate::migration::schema;
use crate::migration::{Alter, Index, Plan, Table};

/// Migration that creates the `<module>_events` table. A module that emits events adds it to its own list
/// of migrations, at a fixed position like every other migration:
///
/// ```ignore
/// fn migrations(&self) -> Vec<Box<dyn Migration>> {
///     vec![
///         Box::new(m0001_create_note::Migration),
///         autoxide_kernel::event::outbox_migration("m0002_create_events", "notes"),
///     ]
/// }
/// ```
pub fn outbox_migration(
    name: &'static str,
    module: &'static str,
) -> Box<dyn crate::migration::Migration> {
    Box::new(OutboxMigration { name, module })
}

struct OutboxMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for OutboxMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.create_table(
            Table::new(&table)
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 128))
                .column(schema::uuid_null("actor_user_id"))
                .column(schema::uuid_null("actor_api_key_id"))
                .column(schema::string_len_null("subject", 200))
                // JSON dạng chữ: chạy giống nhau trên SQLite và Postgres.
                .column(schema::text("payload"))
                .column(schema::timestamp_with_time_zone("occurred_at"))
                // Phần giao event.
                .column(schema::integer("attempts"))
                .column(schema::timestamp_with_time_zone("next_attempt_at"))
                .column(schema::timestamp_with_time_zone_null("claimed_until"))
                .column(schema::timestamp_with_time_zone_null("delivered_at"))
                .column(schema::timestamp_with_time_zone_null("failed_at"))
                .column(schema::text_null("last_error")),
        );
        // Bộ phát tìm event chưa giao theo thời điểm được thử lại.
        plan.create_index(
            Index::new(format!("{table}_pending_idx"))
                .on(&table, ["delivered_at", "failed_at", "next_attempt_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.drop_table(&table);
    }
}

/// Migration that adds the `actor_kind` column (`system` / `user` / `public`) to the `<module>_events`
/// table, so events caused by strangers (form submissions, newsletter signups...) can be told apart from
/// system events. A module that emits events adds it RIGHT AFTER [`outbox_migration`] (new module)
/// or as the next migration (existing module). An old row has no value: it reads as `system` / `user` by
/// `actor_user_id`.
pub fn outbox_actor_migration(
    name: &'static str,
    module: &'static str,
) -> Box<dyn crate::migration::Migration> {
    Box::new(ActorKindMigration { name, module })
}

struct ActorKindMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for ActorKindMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.alter_table(
            Alter::table(&table).add_column(schema::string_len_null("actor_kind", 16)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.alter_table(Alter::table(&table).drop_column("actor_kind"));
    }
}

/// The `<module>_events` table after the tenant upgrade (step 33 A4): `tenant_id` comes first; the
/// dispatcher's sweep index (all tenants) is renamed `…_pending_sweep_idx`. A module adds this to its own
/// migrations:
///
/// ```ignore
/// autoxide_kernel::tenancy::migration::adopt(
///     "m0004_tenancy_helpers",
///     vec![autoxide_kernel::event::tenant_table("notes")],
/// ),
/// ```
pub fn tenant_table(module: &str) -> crate::tenancy::migration::TenantTable {
    let table = super::table_name(module);
    crate::tenancy::migration::TenantTable::new(&table)
        .sweep_index(
            format!("{table}_pending_sweep_idx"),
            ["delivered_at", "failed_at", "next_attempt_at"],
        )
        .drop_index(format!("{table}_pending_idx"))
}

/// Migration that adds `actor_access` (`direct` / `delegation` / `support`) and `actor_access_id` to the
/// `<module>_events` table (step 34): the path by which the actor entered the tenant. Every module
/// that emits events adds it at the END of its own migration list. An old row has no value: it reads as
/// `direct`.
pub fn outbox_access_migration(
    name: &'static str,
    module: &'static str,
) -> Box<dyn crate::migration::Migration> {
    Box::new(AccessMigration { name, module })
}

struct AccessMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for AccessMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        for column in
            [schema::string_len_null("actor_access", 16), schema::uuid_null("actor_access_id")]
        {
            plan.alter_table(Alter::table(&table).add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        for column in ["actor_access", "actor_access_id"] {
            plan.alter_table(Alter::table(&table).drop_column(column));
        }
    }
}
