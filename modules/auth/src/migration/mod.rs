//! Migrations of module `auth`: `m0001_create_auth` creates every table as released in 0.0.1; later ones change it.

mod m0001_create_auth;
mod m0002_totp_failures;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_auth::Migration), Box::new(m0002_totp_failures::Migration)]
}
