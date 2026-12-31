//! Migrations of approval requests added after `m0003`.

use crate::migration::{Alter, Migration, Plan, schema};

/// Whether the command of an approval request runs while the tenant is read-only
/// (`kernel_approval_requests.while_read_only`), kept when it is asked: a person may then approve it in that state. Rows
/// already there: `false`, they wait until the tenant can be written again.
pub(crate) struct ApprovalWhileReadOnly;

impl Migration for ApprovalWhileReadOnly {
    fn name(&self) -> &'static str {
        "m0016_approval_while_read_only"
    }

    fn up(&self, plan: &mut Plan) {
        // Có mặc định: bản cũ còn chạy trong lúc nâng cấp ghi dòng không nêu cột này.
        plan.alter_table(
            Alter::table("kernel_approval_requests")
                .add_column(schema::boolean("while_read_only").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_approval_requests").drop_column("while_read_only"));
    }
}
