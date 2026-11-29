//! Migration của module `mail`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm file mới và một dòng vào
//! cuối [`all`].

mod bounces;

use autoxide_kernel::migration::prelude::MigrationTrait;

pub(crate) fn all() -> Vec<Box<dyn MigrationTrait>> {
    vec![
        autoxide_kernel::job::jobs_migration("m0001_create_jobs", "mail"),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "mail"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "mail"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_helpers",
            vec![
                autoxide_kernel::job::tenant_table("mail"),
                autoxide_kernel::event::tenant_table("mail"),
            ],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "mail"),
        Box::new(bounces::Migration),
    ]
}
