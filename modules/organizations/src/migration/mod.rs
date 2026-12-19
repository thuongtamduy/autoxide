//! Migrations of module `organizations`: `m0001_create_organizations` creates every table, later ones change them.

mod m0001_create_organizations;
mod m0002_unit_quota_slots;
mod m0003_unit_address;
mod m0004_jobs;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_organizations::Migration),
        Box::new(m0002_unit_quota_slots::Migration),
        Box::new(m0003_unit_address::Migration),
        Box::new(m0004_jobs::Migration),
    ]
}
