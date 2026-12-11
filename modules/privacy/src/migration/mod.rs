//! Migrations of module `privacy`: `m0001_create_privacy` creates the tables; `m0002_notice_reconsent` lets a notice
//! version require consent again; `m0003_dossiers` adds the records the controller keeps and files (processing register,
//! impact assessments).

mod m0001_create_privacy;
mod m0002_notice_reconsent;
mod m0003_dossiers;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_privacy::Migration),
        Box::new(m0002_notice_reconsent::Migration),
        Box::new(m0003_dossiers::Migration),
    ]
}
