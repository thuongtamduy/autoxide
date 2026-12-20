//! Migrations of module `notifications`: `m0001_create_notifications` creates every table; `m0002_mail_extras` keeps
//! the copies and attachments of a notification email; `m0003_dedupe_per_kind` makes the dedupe key unique per kind;
//! `m0004_message_list_indexes` gives every filter of the send log an index that matches its order;
//! `m0005_unread_count_index` lets the unread count and the unread inbox page read only an index;
//! `m0006_dedupe_per_recipient` makes the dedupe key unique per kind and recipient;
//! `m0007_drop_private_address_messages` deletes old send-log rows of private-address privacy notices;
//! `m0008_rekey_plain_recipient_keys` drops recipient keys hashed without a key.

mod m0001_create_notifications;
mod m0002_mail_extras;
mod m0003_dedupe_per_kind;
mod m0004_message_list_indexes;
mod m0005_unread_count_index;
mod m0006_dedupe_per_recipient;
mod m0007_drop_private_address_messages;
mod m0008_rekey_plain_recipient_keys;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_notifications::Migration),
        Box::new(m0002_mail_extras::Migration),
        Box::new(m0003_dedupe_per_kind::Migration),
        Box::new(m0004_message_list_indexes::Migration),
        Box::new(m0005_unread_count_index::Migration),
        Box::new(m0006_dedupe_per_recipient::Migration),
        Box::new(m0007_drop_private_address_messages::Migration),
        Box::new(m0008_rekey_plain_recipient_keys::Migration),
    ]
}
