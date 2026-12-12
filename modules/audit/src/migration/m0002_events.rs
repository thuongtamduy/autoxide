//! Bảng event của module (`audit_events`): `audit` bắt đầu phát event của chính nó (`audit.log_exported`, `events.rs`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "audit";
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_events"
    }

    fn up(&self, plan: &mut Plan) {
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
    }
}
