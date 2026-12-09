//! Migrations of module `webhooks`: one, `m0001_create_webhooks`, which creates every table in its current shape.

mod m0001_create_webhooks;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_webhooks::Migration)]
}
