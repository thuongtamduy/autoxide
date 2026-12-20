//! Index of the change feed by record: the feed looks up notes whose share to the caller ended by their ids.

use autoxide_kernel::migration::prelude::*;

const MODULE: &str = "notes";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_changes_record_index"
    }

    fn up(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::sync::create_record_index(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::sync::drop_record_index(plan, MODULE);
    }
}
