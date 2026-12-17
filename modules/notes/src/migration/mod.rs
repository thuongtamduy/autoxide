//! Migrations of module `notes`: `m0001_create_note` creates every table; `m0002_org_required_and_list_indexes` makes
//! `org_id` NOT NULL and adds the indexes of the list; `m0003_title_search` adds the folded title the list search
//! reads.

mod m0001_create_note;
mod m0002_org_required_and_list_indexes;
mod m0003_title_search;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_note::Migration),
        Box::new(m0002_org_required_and_list_indexes::Migration),
        Box::new(m0003_title_search::Migration),
    ]
}
