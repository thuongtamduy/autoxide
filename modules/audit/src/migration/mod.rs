//! Migrations of module `audit`: `m0001_create_audit` creates every table; `m0002_events` adds the module's event
//! table (it records `audit.log_exported`).

mod m0001_create_audit;
mod m0002_events;
pub(crate) mod u0001_sign_chain_heads;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_audit::Migration), Box::new(m0002_events::Migration)]
}

/// Data upgrades of the module: `u0001_sign_chain_heads` signs the head of the default tenant's chain right after
/// `m0001_create_audit` (it needs the program key, which a schema migration does not have).
pub(crate) fn upgrades() -> Vec<Box<dyn autoxide_kernel::migration::DataUpgrade>> {
    vec![Box::new(u0001_sign_chain_heads::SignChainHeads)]
}
