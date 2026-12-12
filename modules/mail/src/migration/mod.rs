//! Migrations of module `mail`: `m0001_create_mail` creates every table; `m0002_message_copies` logs each recipient of a
//! mail (to, cc, bcc) and why a mail failed on our side; `m0003_bounce_suppressed_index` indexes the bounce list filtered
//! by `suppressed`.

mod m0001_create_mail;
mod m0002_message_copies;
mod m0003_bounce_suppressed_index;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_mail::Migration),
        Box::new(m0002_message_copies::Migration),
        Box::new(m0003_bounce_suppressed_index::Migration),
    ]
}
