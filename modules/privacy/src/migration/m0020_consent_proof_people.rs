//! Index of the consent history rows that still carry a proof about someone (`guardian_name`, `evidence`) with no end date, by
//! person: the daily job that looks for people without an account (`gone.rs`) reads these rows only, not the whole history.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const INDEX: &str = "privacy_consent_open_proof_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_consent_proof_people"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(INDEX).on("privacy_consent", ["tenant_id", "user_id"]).filter(
                "proof_until IS NULL AND (guardian_name IS NOT NULL OR evidence IS NOT NULL)",
            ),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "privacy_consent");
    }
}
