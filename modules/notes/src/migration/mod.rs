//! Migrations of module `notes`: `m0001_create_note` creates every table; `m0002_org_required_and_list_indexes` makes
//! `org_id` NOT NULL and adds the indexes of the list.

mod m0001_create_note;
mod m0002_org_required_and_list_indexes;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_note::Migration),
        Box::new(m0002_org_required_and_list_indexes::Migration),
    ]
}
