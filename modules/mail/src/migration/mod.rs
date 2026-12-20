//! Migrations of module `mail`: `m0001_create_mail` creates every table; `m0002_message_copies` logs each recipient of a
//! mail (to, cc, bcc) and why a mail failed on our side; `m0003_bounce_suppressed_index` indexes the bounce list filtered
//! by `suppressed`; `m0004_recipient_user` links mail and bounces to the
//! recipient's account, so deleting the account deletes them; `m0005_message_id` keeps the mail's `Message-ID` on each
//! row, so provider feedback naming it reaches the right tenant and mail; `m0006_private_recipients` keeps the log
//! of mail with a private recipient (and the mail itself while it waits) apart from the mail log, out of the job table
//! and out of tenant exports, and blocks such an address after a hard bounce by a keyed hash only.

mod m0001_create_mail;
mod m0002_message_copies;
mod m0003_bounce_suppressed_index;
mod m0004_recipient_user;
mod m0005_message_id;
mod m0006_private_recipients;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_mail::Migration),
        Box::new(m0002_message_copies::Migration),
        Box::new(m0003_bounce_suppressed_index::Migration),
        Box::new(m0004_recipient_user::Migration),
        Box::new(m0005_message_id::Migration),
        Box::new(m0006_private_recipients::Migration),
    ]
}
