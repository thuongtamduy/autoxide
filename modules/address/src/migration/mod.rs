//! Migrations of module `address`: `m0001_create_address` creates every table; `m0002_unit_code_page_index` adds
//! the index for the search page.

mod m0001_create_address;
mod m0002_unit_code_page_index;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_address::Migration), Box::new(m0002_unit_code_page_index::Migration)]
}
