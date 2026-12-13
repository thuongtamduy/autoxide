//! Migrations of module `notifications`: `m0001_create_notifications` creates every table; `m0002_mail_extras` keeps
//! the copies and attachments of a notification email; `m0003_dedupe_per_kind` makes the dedupe key unique per kind;
//! `m0004_message_list_indexes` gives every filter of the send log an index that matches its order.

mod m0001_create_notifications;
mod m0002_mail_extras;
mod m0003_dedupe_per_kind;
mod m0004_message_list_indexes;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_notifications::Migration),
        Box::new(m0002_mail_extras::Migration),
        Box::new(m0003_dedupe_per_kind::Migration),
        Box::new(m0004_message_list_indexes::Migration),
    ]
}
