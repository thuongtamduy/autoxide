//! Migrations of module `organizations`: one, `m0001_create_organizations`, which creates every table in its current shape.

mod m0001_create_organizations;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_organizations::Migration)]
}
