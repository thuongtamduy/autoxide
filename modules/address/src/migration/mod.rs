//! Migrations of module `address`: one, `m0001_create_address`, which creates every table in its current shape.

mod m0001_create_address;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_address::Migration)]
}
