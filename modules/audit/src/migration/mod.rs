//! Migrations of module `audit`: one, `m0001_create_audit`, which creates every table in its current shape.

mod m0001_create_audit;
pub(crate) mod u0001_sign_chain_heads;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_audit::Migration)]
}

/// Data upgrades of the module: `u0001_sign_chain_heads` signs the head of the default tenant's chain right after
/// `m0001_create_audit` (it needs the program key, which a schema migration does not have).
pub(crate) fn upgrades() -> Vec<Box<dyn autoxide_kernel::migration::DataUpgrade>> {
    vec![Box::new(u0001_sign_chain_heads::SignChainHeads)]
}
