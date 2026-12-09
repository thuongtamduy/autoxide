//! Migrations of module `files`: one, `m0001_create_files`, which creates every table in its current shape.

mod m0001_create_files;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_files::Migration)]
}
