//! Migrations of module `audit`: `m0001_create_audit` creates every table; `m0002_events` adds the module's event
//! table (it records `audit.log_exported`); `m0003_drop_occurred_index` drops the
//! `occurred_at` index (time filters go by the UUIDv7 `id` range); `m0004_verification` keeps the latest chain check of
//! each tenant; `m0005_request_origin` adds the request id, client
//! address and source port of each entry; `m0006_entry_tenant_key` keys entries by (`tenant_id`, `id`) (a split
//! records an entry again for the new tenant with the same id); `m0007_forgotten_key_index` indexes the proofs by
//! (`tenant_id`, `key_id`, `subject`) for a chain key rotation's hand-over.

mod m0001_create_audit;
mod m0002_events;
mod m0003_drop_occurred_index;
mod m0004_verification;
mod m0005_request_origin;
mod m0006_entry_tenant_key;
mod m0007_forgotten_key_index;
pub(crate) mod u0001_sign_chain_heads;
mod u0002_origin_out_of_chain;
pub(crate) mod u0003_unkeyed_hashes;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_audit::Migration),
        Box::new(m0002_events::Migration),
        Box::new(m0003_drop_occurred_index::Migration),
        Box::new(m0004_verification::Migration),
        Box::new(m0005_request_origin::Migration),
        Box::new(m0006_entry_tenant_key::Migration),
        Box::new(m0007_forgotten_key_index::Migration),
    ]
}

/// Data upgrades of the module: `u0001_sign_chain_heads` signs the head of the default tenant's chain right after
/// `m0001_create_audit` (it needs the program key, which a schema migration does not have); `u0003_unkeyed_hashes`
/// removes the data of entries an older recorder wrote with unkeyed hashes, keeping the chain checkable.
pub(crate) fn upgrades() -> Vec<Box<dyn autoxide_kernel::migration::DataUpgrade>> {
    vec![
        Box::new(u0001_sign_chain_heads::SignChainHeads),
        Box::new(u0002_origin_out_of_chain::OriginOutOfChain),
        Box::new(u0003_unkeyed_hashes::UnkeyedHashes),
    ]
}
