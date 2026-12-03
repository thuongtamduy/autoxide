//! Index `audit_entry(tenant_id, actor_kind, id)` (bước 51 P12): lọc nhật ký theo loại bên
//! làm (`?actor_kind=agent,service`) đi theo index.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const INDEX: &str = "audit_entry_actor_kind_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_actor_kind_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(INDEX).on("audit_entry", ["tenant_id", "actor_kind", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "audit_entry");
    }
}
