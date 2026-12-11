//! Migrations of module `webhooks`: `m0001_create_webhooks` creates the tables, `m0002_endpoint_load` adds per-endpoint
//! send slots and backoff.

mod m0001_create_webhooks;
mod m0002_endpoint_load;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_webhooks::Migration), Box::new(m0002_endpoint_load::Migration)]
}
