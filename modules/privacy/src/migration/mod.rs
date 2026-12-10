//! Migrations of module `privacy`: one, `m0001_create_privacy`, which creates every table in its current shape.

mod m0001_create_privacy;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_privacy::Migration)]
}
