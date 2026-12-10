//! Migrations of module `auth`: one, `m0001_create_auth`, which creates every table in its current shape.

mod m0001_create_auth;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_auth::Migration)]
}
