//! Migrations of module `auth`: `m0001_create_auth` creates every table as released in 0.0.1; later ones change it.

mod m0001_create_auth;
mod m0002_totp_failures;
mod m0003_service_accounts;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_auth::Migration),
        Box::new(m0002_totp_failures::Migration),
        Box::new(m0003_service_accounts::Migration),
    ]
}
