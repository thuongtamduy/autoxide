//! Migrations of module `notes`: `m0001_create_note` creates every table and index in their current shape.

mod m0001_create_note;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_note::Migration)]
}
