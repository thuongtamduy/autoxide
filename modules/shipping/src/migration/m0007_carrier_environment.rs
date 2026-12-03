//! Cột `sandbox` (bool) của `shipping_carrier_accounts` → cột `environment` (`production` |
//! `sandbox`), cùng quy ước với mọi bộ nối nhà cung cấp khác (`Environment` của kernel).
//! Dữ liệu cũ chuyển đúng: `sandbox = true` → `sandbox`, còn lại `production`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "shipping_carrier_accounts";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_carrier_environment"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE)
                .add_column(schema::string_len("environment", 16).default("production")),
        );
        plan.sql(
            "UPDATE shipping_carrier_accounts SET environment = 'sandbox' WHERE sandbox = TRUE",
        );
        // migration-safety: cột cũ đã chuyển hết sang `environment`; trước 1.0 không giữ bản chạy song song.
        plan.alter_table(Alter::table(TABLE).drop_column("sandbox"));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::boolean("sandbox").default(false)));
        plan.sql(
            "UPDATE shipping_carrier_accounts SET sandbox = TRUE WHERE environment = 'sandbox'",
        );
        // migration-safety: đường lùi, cột `sandbox` đã được khôi phục ở trên.
        plan.alter_table(Alter::table(TABLE).drop_column("environment"));
    }
}
