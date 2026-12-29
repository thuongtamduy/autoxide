//! Migrations of module `webhooks`: `m0001_create_webhooks` creates the tables, `m0002_endpoint_load` adds per-endpoint
//! send slots and backoff, `m0003_delivery_list_indexes` adds the indexes of the delivery list,
//! `m0004_delivery_bodies` lets the cleanup remove delivery bodies early and indexes deliveries by endpoint and status,
//! `m0005_pause_outside_endpoints` pauses what people of a former parent tenant had set up.

mod m0001_create_webhooks;
mod m0002_endpoint_load;
mod m0003_delivery_list_indexes;
mod m0004_delivery_bodies;
mod m0005_pause_outside_endpoints;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_webhooks::Migration),
        Box::new(m0002_endpoint_load::Migration),
        Box::new(m0003_delivery_list_indexes::Migration),
        Box::new(m0004_delivery_bodies::Migration),
        Box::new(m0005_pause_outside_endpoints::Migration),
    ]
}
