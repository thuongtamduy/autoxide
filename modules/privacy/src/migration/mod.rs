//! Migrations of module `privacy`: `m0001_create_privacy` creates the tables; `m0002_notice_reconsent` lets a notice
//! version require consent again; `m0003_dossiers` adds the records the controller keeps and files (processing register,
//! impact assessments); `m0004_controller` adds the tenant's legal-entity profile that fills the controller line of those
//! dossiers; `m0005_request_evidence` keeps the proof that a request to delete was carried out;
//! `m0006_request_lift` records who lifted a completed restriction or objection, when and why; `m0007_subjects` adds
//! data subjects without an account (looked up by a keyed hash) and consent given by a parent or guardian;
//! `m0008_request_guardian` records the parent or guardian who made a request for a child; `m0009_request_links` keeps,
//! for a day at most, the address of a person without an account who asked for a new request link, and counts those
//! asks; `m0010_breach_individual_notice` records when the subjects of a breach were notified one by one after a public
//! notice; `m0011_subject_representative` records why an adult has a legal representative; `m0012_request_lists`
//! indexes the staff lists of requests by deadline, assignee, and subject with status; `m0013_legal_basis` records the
//! legal basis of each purpose and notice version, and the ground a request was refused on; `m0014_breach_record`
//! records the report confirming a breach and indexes closed breaches for deletion after the keeping period;
//! `m0015_dossier_updates` keeps the deadline to update a filed impact assessment and its reminders;
//! `m0016_request_contact` keeps, for a day after the request closes at most, the address to tell a person without an
//! account, or a parent or guardian, how the request stands; `m0017_request_link_resolved` records when a request link
//! ask was looked up, matched or not, and keeps unmatched asks for the same day; `m0018_consent_proof` records until
//! when the proof kept with the consents of an erased person stays; `m0019_consent_agent` records which AI agent recorded
//! a consent and who approved it; `m0020_consent_proof_people` indexes by person the proof still kept with no end date.

mod m0001_create_privacy;
mod m0002_notice_reconsent;
mod m0003_dossiers;
mod m0004_controller;
mod m0005_request_evidence;
mod m0006_request_lift;
mod m0007_subjects;
mod m0008_request_guardian;
mod m0009_request_links;
mod m0010_breach_individual_notice;
mod m0011_subject_representative;
mod m0012_request_lists;
mod m0013_legal_basis;
mod m0014_breach_record;
mod m0015_dossier_updates;
mod m0016_request_contact;
mod m0017_request_link_resolved;
mod m0018_consent_proof;
mod m0019_consent_agent;
mod m0020_consent_proof_people;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_privacy::Migration),
        Box::new(m0002_notice_reconsent::Migration),
        Box::new(m0003_dossiers::Migration),
        Box::new(m0004_controller::Migration),
        Box::new(m0005_request_evidence::Migration),
        Box::new(m0006_request_lift::Migration),
        Box::new(m0007_subjects::Migration),
        Box::new(m0008_request_guardian::Migration),
        Box::new(m0009_request_links::Migration),
        Box::new(m0010_breach_individual_notice::Migration),
        Box::new(m0011_subject_representative::Migration),
        Box::new(m0012_request_lists::Migration),
        Box::new(m0013_legal_basis::Migration),
        Box::new(m0014_breach_record::Migration),
        Box::new(m0015_dossier_updates::Migration),
        Box::new(m0016_request_contact::Migration),
        Box::new(m0017_request_link_resolved::Migration),
        Box::new(m0018_consent_proof::Migration),
        Box::new(m0019_consent_agent::Migration),
        Box::new(m0020_consent_proof_people::Migration),
    ]
}
