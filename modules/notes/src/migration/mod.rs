//! Migrations of module `notes`: `m0001_create_note` creates the tables, later ones add to them.

mod m0001_create_note;
mod m0002_changes_record_index;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_note::Migration), Box::new(m0002_changes_record_index::Migration)]
}
