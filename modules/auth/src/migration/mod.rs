//! Migrations of module `auth`: `m0001_create_auth` creates every table as released in 0.0.1; later ones change it.

mod m0001_create_auth;
mod m0002_totp_failures;
mod m0003_service_accounts;
mod m0004_pending_registrations;
mod m0005_list_indexes;
mod m0006_delegation_role_index;
mod m0007_role_permission_index;
mod m0008_refresh_signed_out;
mod m0009_membership_unit_user_index;
mod m0010_oauth_revoked_tokens;
mod m0011_admin_requires_mfa;
mod m0012_user_name_search;
mod m0013_scim_token_limits;
mod m0014_user_phone;
mod m0015_identity_verification;
mod m0016_identity_by_owner;
mod m0017_deleted_account_leftovers;
mod m0018_expiry_notices;
mod m0019_flat_tenants;
mod m0020_deleted_accounts;
mod m0021_drop_scim;
mod m0022_limit_denials;
mod m0023_sweep_indexes;
#[cfg(test)]
mod scim_upgrade_tests;
#[cfg(test)]
mod upgrade_tests;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_auth::Migration),
        Box::new(m0002_totp_failures::Migration),
        Box::new(m0003_service_accounts::Migration),
        Box::new(m0004_pending_registrations::Migration),
        Box::new(m0005_list_indexes::Migration),
        Box::new(m0006_delegation_role_index::Migration),
        Box::new(m0007_role_permission_index::Migration),
        Box::new(m0008_refresh_signed_out::Migration),
        Box::new(m0009_membership_unit_user_index::Migration),
        Box::new(m0010_oauth_revoked_tokens::Migration),
        Box::new(m0011_admin_requires_mfa::Migration),
        Box::new(m0012_user_name_search::Migration),
        Box::new(m0013_scim_token_limits::Migration),
        Box::new(m0014_user_phone::Migration),
        Box::new(m0015_identity_verification::Migration),
        Box::new(m0016_identity_by_owner::Migration),
        Box::new(m0017_deleted_account_leftovers::Migration),
        Box::new(m0018_expiry_notices::Migration),
        Box::new(m0019_flat_tenants::Migration),
        Box::new(m0020_deleted_accounts::Migration),
        Box::new(m0021_drop_scim::Migration),
        Box::new(m0022_limit_denials::Migration),
        Box::new(m0023_sweep_indexes::Migration),
    ]
}
