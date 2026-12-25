//! `privacy_consent.by_agent`, `agent_credential_id`, `approval_id`, `approved_by`: whether an AI agent recorded the
//! answer, which one (its API key or OAuth grant), and, for a consent, the approval request and the person who approved
//! it. An older entry counts as not recorded by an agent. `privacy_consent_state.refused_at`: the latest time anyone said no, never
//! moved by a consent, so that a consent an agent asked for earlier is not recorded over it.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_consent_agent"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_consent").add_column(schema::boolean("by_agent").default(false)),
        );
        for column in ["agent_credential_id", "approval_id", "approved_by"] {
            plan.alter_table(Alter::table("privacy_consent").add_column(schema::uuid_null(column)));
        }
        plan.alter_table(
            Alter::table("privacy_consent_state")
                .add_column(schema::timestamp_with_time_zone_null("refused_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_consent_state").drop_column("refused_at"));
        for column in ["approved_by", "approval_id", "agent_credential_id", "by_agent"] {
            plan.alter_table(Alter::table("privacy_consent").drop_column(column));
        }
    }
}
