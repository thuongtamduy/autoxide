//! Migrations of module `mail`: one, `m0001_create_mail`, which creates every table in its current shape.

mod m0001_create_mail;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_mail::Migration)]
}
