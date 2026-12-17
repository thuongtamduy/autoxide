//! Bảng job của module (`address_jobs`): job `address.import_bundled` tự nhập danh mục đóng gói.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "address";
const HELPERS: &[HelperTable] = &[HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_jobs"
    }

    fn up(&self, plan: &mut Plan) {
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
    }
}
