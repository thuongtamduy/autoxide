//! Migrations of the module, in the order they are applied. A migration that was released is
//! never edited: add a new file and one line at the end of [`all`].

mod m0001_create_bookmark;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![Box::new(m0001_create_bookmark::Migration)]
}
