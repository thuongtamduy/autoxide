//! Migrations of module `address`: `m0001_create_address` creates the unit tables; `m0002_unit_code_page_index` adds
//! the index for the search page; `m0003_create_unit_mapping` adds the old-to-new conversion tables; `m0004_jobs` adds the job table (job `address.import_bundled`).

mod m0001_create_address;
mod m0002_unit_code_page_index;
mod m0003_create_unit_mapping;
mod m0004_jobs;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_address::Migration),
        Box::new(m0002_unit_code_page_index::Migration),
        Box::new(m0003_create_unit_mapping::Migration),
        Box::new(m0004_jobs::Migration),
    ]
}
